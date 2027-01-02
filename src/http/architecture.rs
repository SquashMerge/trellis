//! The checkout's one Architecture owner (#556).
//!
//! The owner computes one [`ArchitectureCore`] for the published head and the reviewed rules
//! file, off every request path, and publishes it. Workers hint and reads submit demand;
//! neither computes, and any number of concurrent readers share one build. Reads recheck the
//! pin and the rules hash against what is published, so a new revision or a changed rules
//! file is never served from an older core. A page can stay on an older retained revision, so
//! the owner keeps the core it replaced and builds one such revision when a page asks.
//!
//! A read waits on the owner's signal, and its wait is bounded by what the caller can afford.
//! When that runs out it gets a typed [`ArchitectureBuilding`] with the progress so far.
use super::DaemonState;
use crate::architecture_core::{
    ArchitectureBuildPath, ArchitectureCore, ArchitectureProgress, ArchitectureReadA, CoreFailure,
    FullReason, ReferenceWorkMargin, finish_architecture, prepare_architecture_from,
};
#[cfg(feature = "test-support")]
use crate::architecture_core::{
    ArchitectureExecutionBranch, ArchitectureExecutionHook, ArchitectureExecutionObserver,
    ArchitectureExecutionScope, ArchitectureExecutionTrace,
};
use crate::model::IndexPin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "architecture_orders.rs"]
mod orders;
#[path = "architecture_proposal.rs"]
mod proposal;
pub use crate::architecture_core::ArchitectureBuilding;
pub(crate) use crate::architecture_core::{BuildFailed, CoreRules, RETRY_AFTER_MS, WantedRules};
pub(crate) use proposal::{ProposalKey, ProposalRequest};

/// How long a browser read waits before it answers `building`; the page asks again.
#[cfg(not(feature = "test-support"))]
const BROWSER_WAIT: Duration = Duration::from_secs(1);
/// How long a revision metrics read waits for a running build instead of repeating its work.
/// With the read it may then do itself, it stays under the browser's 15 s request timeout.
pub(crate) const METRICS_WAIT: Duration = Duration::from_secs(5);
/// A waiter's cancellation and deadline have no signal here, so it looks at them this often.
const CHECK_WHILE_WAITING: Duration = Duration::from_millis(100);
/// External contention has no completion signal, so a failed build retries on this bound.
const CONTENTION_RETRY: Duration = Duration::from_secs(1);
/// Then contention waits for the next hint or read, and any other fault is reported.
const CONTENTION_RETRIES: u32 = 5;
/// A reported fault that may pass is tried again after this long, then twice as long each
/// time, up to `LATER_ATTEMPT_MAX` (#1877).
const LATER_ATTEMPT: Duration = Duration::from_secs(60);
const LATER_ATTEMPT_MAX: Duration = Duration::from_secs(60 * 60);
/// A turn waits on a live publication's own end signal before it reads (#1245); this bound
/// is only a liveness backstop, for a publication that outlasts it.
const PUBLICATION_WAIT_BACKSTOP: Duration = Duration::from_secs(60);

/// What a read needs from a core: its pin and, for a rule read, this rules file.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CoreKey {
    pin: IndexPin,
    rules_hash: Option<String>,
}

/// A published build failure that may pass, which the owner tries again by itself (#1877).
#[derive(Debug)]
pub(crate) struct BuildMayPass(String);
impl std::fmt::Display for BuildMayPass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for BuildMayPass {}

/// What the owner knows of a core Explore found missing (#2182).
enum Missing {
    /// A core or a failure is published for it.
    Answered,
    /// No build of it is coming before the owner's own next attempts.
    Failed(CoreFailure),
    /// The head or its rules are others now.
    Replaced,
    /// Another core is asked for, and the owner has not read the state this one is of. Nothing
    /// is accepted.
    Unread,
    /// Its build runs, is due, or can be asked for. A head or rules file the owner has not
    /// read yet is one of these.
    Building(Option<ArchitectureProgress>),
}

/// What a call whose new read has not finished at its deadline answers instead (#2182).
pub(crate) enum Overdue {
    /// `expectedBasis` is not the head any more, which is this one.
    Moved(IndexPin),
    /// The core of the head and its rules is being built.
    Building(ArchitectureBuilding),
    /// The build the call waited for has ended, and is still the one of the head and its rules
    /// (#2135).
    Ended,
}

/// The core an Explore question needs (#2182).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CoreNeed {
    No,
    /// Any core of the head that resolved imports as its rules do.
    Mapped,
    /// The core of the head and its rules.
    Exact,
    /// Only the read can tell.
    Unknown,
}

/// The rules file of a head.
#[derive(Clone, Copy)]
pub(crate) enum RulesFile<'a> {
    Missing,
    Broken,
    Hash(&'a str),
}

/// What a turn does for the head it read.
struct HeadTurn {
    /// The head has no answer yet: nothing else is built before it, but an older revision while
    /// it waits for its catch-up.
    due: bool,
    /// Its build starts now.
    build: bool,
    /// It waits for its catch-up.
    defer: bool,
}

/// The one core Explore questions asked the owner for, until it is published, has failed, or
/// the head or its rules are others (#2182).
#[cfg_attr(test, derive(Clone))]
struct Request {
    key: CoreKey,
    /// `OwnerState::reads` when it was accepted: a turn that began later can fail it.
    since: u64,
    /// `ArchitectureBuilding::since` of the latest question that shares it (`Live::supersedes`).
    read: Option<u64>,
}

/// The head and its rules as one read saw them: what the owner's published core must answer.
#[cfg_attr(test, derive(Clone))]
struct Live {
    key: CoreKey,
    /// Some rules file does not load, so `key` names the fallback rules (`owner_rules_at`).
    unreadable: bool,
    /// The import specifier mappings of those rules (#1131).
    specifiers: Vec<crate::architecture_inputs::SpecifierMapping>,
    /// This read's place among `OwnerState::reads`.
    read: u64,
}
impl Live {
    /// Whether this is proved to be newer than what a read that began after `since` saw: a
    /// newer revision, or an observation that began after that read. A head or rules file that
    /// only differs may be one the owner has not read yet.
    fn supersedes(&self, pin: IndexPin, rules: CoreRules<'_>, since: Option<u64>) -> bool {
        let head = self.key.pin;
        if head.index_generation == pin.index_generation
            && head.index_revision != pin.index_revision
        {
            return head.index_revision > pin.index_revision;
        }
        (head != pin || !rules.admits(self.key.rules_hash.as_deref()))
            && since.is_none_or(|since| self.read > since)
    }

    /// `rules` is what `owner_rules_at` read for the head, in the read `begin_read` counted.
    fn new(
        read: u64,
        pin: IndexPin,
        (config, unreadable): &(Option<crate::rules::Config>, bool),
    ) -> Self {
        let config = config.as_ref();
        Self {
            read,
            key: CoreKey {
                pin,
                rules_hash: config.map(|config| config.content_hash.clone()),
            },
            unreadable: *unreadable,
            specifiers: config.map_or_else(Vec::new, |config| config.specifiers().to_vec()),
        }
    }

    fn rules(&self) -> RulesFile<'_> {
        match &self.key.rules_hash {
            _ if self.unreadable => RulesFile::Broken,
            Some(hash) => RulesFile::Hash(hash),
            None => RulesFile::Missing,
        }
    }

    /// A rules file that does not load answers its own reads, and metrics do not depend on
    /// it, so a core of this revision is enough, unless that core resolved references through
    /// specifier mappings (#1131): a file that does not load maps nothing, so the owner then
    /// builds the core of no file.
    fn answered_by(&self, published: &Published) -> bool {
        published.key == self.key
            || (self.unreadable
                && published.key.pin == self.key.pin
                && published.specifiers == self.specifiers)
    }
}

#[cfg_attr(test, derive(Clone))]
struct Published {
    key: CoreKey,
    outcome: Result<Arc<ArchitectureCore>, CoreFailure>,
    /// An ordinary fault outlasted its retries, and may still pass. One classic read takes
    /// this failure, and then the head has no answer: the next worker step or read builds it
    /// again. Explore's reads leave it, and it is tried again when `OwnerState::later` is due.
    report_once: bool,
    /// The import specifier mappings the build resolved through (#1131), whether it
    /// succeeded or failed.
    specifiers: Vec<crate::architecture_inputs::SpecifierMapping>,
}
impl Published {
    fn answers(&self, pin: IndexPin, rules: CoreRules<'_>) -> bool {
        self.key.pin == pin && rules.admits(self.key.rules_hash.as_deref())
    }
}

#[cfg_attr(test, derive(Clone))]
struct Running {
    pin: IndexPin,
    rules_hash: Option<String>,
    progress: Option<ArchitectureProgress>,
    /// A borrowed base belongs to the episode at selection. Once invalidated, this
    /// operation stays cancelled even if the live hash returns to its original value.
    base_cancelled: Option<Arc<AtomicBool>>,
    /// The import specifier mappings the build resolves through (#1131).
    specifiers: Vec<crate::architecture_inputs::SpecifierMapping>,
}

fn check_base_episode(cancelled: Option<&AtomicBool>) -> anyhow::Result<()> {
    anyhow::ensure!(
        !cancelled.is_some_and(|cancelled| cancelled.load(Ordering::Acquire)),
        "cancelled: architecture base episode ended"
    );
    Ok(())
}

#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
struct OwnerState {
    /// Something may have changed; the owner compares head and rules with what it published.
    hinted: bool,
    /// What Explore questions asked for (#2182). A build of it is not left to a catch-up.
    request: Option<Request>,
    /// A read asked for a core. Only a test's on-demand owner waits for this.
    #[cfg(feature = "test-support")]
    demanded: bool,
    shutdown: bool,
    thread_started: bool,
    /// The owner thread is in a turn: it may take a lease and build.
    stepping: bool,
    running: Option<Running>,
    /// Newest first: the head's core and the one before it, or one a page asked for.
    published: Vec<Published>,
    /// An older retained revision a page is showing and no published core answers.
    older: Option<CoreKey>,
    /// Counts the requests for an older revision (#1569 review): each submission is told
    /// apart from an equal key submitted again, so a turn decides only the one it sampled.
    older_submission: u64,
    /// The head the owner last read.
    head: Option<IndexPin>,
    retry_at: Option<Instant>,
    retries: u32,
    /// Contention used up the attempts at the live head and rules. The owner's own next series
    /// starts over, an Explore question does not (#2182).
    spent: Option<CoreFailure>,
    /// The `reads` at the start of the last turn that could not do its work, and why: what
    /// Explore questions that waited for it get (#2182).
    declined: Option<(u64, CoreFailure)>,
    /// When the live head and rules, whose build last failed in a way that may pass, are due
    /// another attempt. `None` once they change: a failure that answers them then, published
    /// before the change, is due at once.
    later: Option<Later>,
    /// The head whose build this owner skipped because a semantic catch-up of that same head
    /// was queued (#1313 T10b): the catch-up's publication supersedes it. The semantic
    /// maintenance owner clears it when a catch-up unit ends.
    deferred: Option<IndexPin>,
    /// Heads whose build is not skipped (again): a read asked for each, or a unit of its
    /// catch-up ended without publishing it. One entry per pin, so a read of an older pin
    /// never displaces the head's (#1313 T10b review); a turn drops pins older than its head.
    asked: Vec<IndexPin>,
    /// Counts catch-up units that ended, so a turn that sampled the queue before a unit ended
    /// does not skip on that sample.
    catchup_settles: u64,
    /// The head and rules last read, by a worker step or by the owner. A hash returning after
    /// a different live hash starts a new eligibility episode.
    live: Option<Live>,
    /// Counts the reads of head and rules, and the turns, as each begins (#2182): which
    /// observation is newer, and whether one began after a question's own read.
    reads: u64,
    eligible: Vec<CoreKey>,
    /// #1376 part 2: the one proposal slot.
    proposal: proposal::Slot,
}
/// A checkout holds at most this many cores.
const PUBLISHED_CORES: usize = 2;

/// #1877: a failure that may pass is built again without a read asking for it, one build at a
/// time and ever more rarely. A worker step starts a due attempt; this adds no timer.
#[cfg_attr(test, derive(Clone))]
struct Later {
    failures: u32,
    due: Instant,
}
impl Later {
    fn wait(failures: u32) -> Duration {
        let doubled = 1u32.checked_shl(failures.saturating_sub(1));
        doubled.map_or(LATER_ATTEMPT_MAX, |times| {
            LATER_ATTEMPT.saturating_mul(times).min(LATER_ATTEMPT_MAX)
        })
    }
}

impl OwnerState {
    /// Whether a turn is running or due.
    #[cfg(test)]
    fn pending(&self) -> bool {
        self.hinted || self.stepping || self.retry_at.is_some()
    }

    /// Record the head and rules just read. A build for others than the last read starts with
    /// all its retries (#1877). `false`: a read that began later has recorded others, which stay.
    fn observe(&mut self, live: Live) -> bool {
        if let Some(last) = &self.live
            && last.read > live.read
        {
            return last.key == live.key;
        }
        let episode = |live: &Live| (live.key.pin.index_generation, live.key.rules_hash.clone());
        if self.live.as_ref().map(episode) != Some(episode(&live)) {
            self.eligible.clear();
            if let Some(cancelled) = self
                .running
                .as_ref()
                .and_then(|run| run.base_cancelled.as_ref())
            {
                cancelled.store(true, Ordering::Release);
            }
        }
        if self.live.as_ref().map(|last| &last.key) != Some(&live.key) {
            self.retries = 0;
            self.later = None;
            self.spent = None;
            // A retry that waited was of the old ones.
            self.hinted |= self.retry_at.take().is_some();
        }
        if self.request.as_ref().is_some_and(|request| {
            let rules = CoreRules::Exactly(request.key.rules_hash.as_deref());
            live.supersedes(request.key.pin, rules, request.read)
        }) {
            self.request = None;
        }
        self.live = Some(live);
        true
    }

    /// The core, or failure, published for the head and rules last read.
    fn live_answer(&self) -> Option<&Published> {
        let live = self.live.as_ref()?;
        self.published.iter().find(|p| live.answered_by(p))
    }

    /// Whether the published failure of the head and rules last read may pass, and is due
    /// another attempt. `publish_passing` schedules each failure of the live ones, a panic
    /// too, so an attempt that fails again is never due at once.
    fn later_due(&self) -> bool {
        self.live_answer().is_some_and(|p| p.report_once)
            && self
                .later
                .as_ref()
                .is_none_or(|later| later.due <= Instant::now())
    }

    /// Whether the head and rules last read need a build: nothing published answers them, or
    /// only a failure that is due another attempt.
    fn unanswered(&self) -> bool {
        self.live_answer().is_none() || self.later_due()
    }

    /// Whether the head and rules last read need a build that nothing else brings (#1865). It
    /// asks what is published, not what changed, so a build that something else replaced,
    /// skipped or gave up stays owed until it is made. A head deferred to its semantic
    /// catch-up is not owed: the end of the catch-up's unit wakes the owner.
    fn owed(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|live| self.deferred != Some(live.key.pin) && self.unanswered())
    }

    /// Whether `key` was the head's build, and a step read its head or rules as changed
    /// meanwhile. Its failure is of an old input: it is not published, and uses none of the
    /// new one's retries (#1877).
    fn moved(&self, key: &CoreKey) -> bool {
        self.head == Some(key.pin) && self.live.as_ref().is_some_and(|live| live.key != *key)
    }

    /// Set when the live head and rules are tried again, after an attempt at them failed.
    fn attempt_failed(&mut self, key: &CoreKey) {
        if self.live.as_ref().is_some_and(|live| live.key == *key) {
            let failures = self.later.as_ref().map_or(0, |later| later.failures) + 1;
            self.later = Some(Later {
                failures,
                due: Instant::now() + Later::wait(failures),
            });
        }
    }

    /// A build of `key` panicked, and whether `key` is still current could not be read. A failure
    /// that already answers `key` stays, and its next attempt waits as after any other. Without
    /// one the build is tried again on contention's bound, and a hint that came meanwhile waits
    /// for that too, so that hints cannot make a build that keeps panicking run in a loop.
    fn attempt_unread(&mut self, key: &CoreKey) {
        let live = self.live.as_ref().is_some_and(|live| live.key == *key);
        if live && self.live_answer().is_some_and(|p| p.report_once) {
            self.attempt_failed(key);
        } else if std::mem::take(&mut self.hinted) || self.retries < CONTENTION_RETRIES {
            self.retries = (self.retries + 1).min(CONTENTION_RETRIES);
            self.retry_at = Some(Instant::now() + CONTENTION_RETRY);
        } else {
            self.attempts_spent(key, CoreFailure::panicked());
        }
    }

    /// The attempts at `key` are used up.
    fn attempts_spent(&mut self, key: &CoreKey, failure: CoreFailure) {
        if self.live.as_ref().is_some_and(|live| live.key == *key) {
            self.spent = Some(failure);
        }
        self.settle_request(key);
    }

    fn settle_request(&mut self, key: &CoreKey) {
        if self
            .request
            .as_ref()
            .is_some_and(|request| request.key == *key)
        {
            self.request = None;
        }
    }

    /// The turn that began at `turn` could not do its work.
    fn decline(&mut self, turn: u64, failure: CoreFailure) {
        if self
            .request
            .as_ref()
            .is_some_and(|request| request.since < turn)
        {
            self.request = None;
        }
        self.declined = Some((turn, failure));
    }

    /// The turn that began at `turn` ended. A request it neither answered nor left to another
    /// turn fails, so that no question waits for a build that is not coming. But if the turn read
    /// other rules, a question that shares the request may have read them later: the next
    /// turn's read decides.
    fn settle_turn(&mut self, turn: u64) {
        let Some(request) = self.request.as_ref().filter(|request| request.since < turn) else {
            return;
        };
        if self.hinted || self.retry_at.is_some() {
            return;
        }
        let other = |live: &Live| live.read > turn && live.key != request.key;
        if self.live.as_ref().is_some_and(other) {
            self.hinted = true;
        } else {
            self.decline(turn, CoreFailure::panicked());
        }
    }

    /// Publish a failure that may pass, and set when the live head and rules are tried again.
    fn publish_passing(
        &mut self,
        key: CoreKey,
        failure: CoreFailure,
        specifiers: Vec<crate::architecture_inputs::SpecifierMapping>,
    ) {
        self.attempt_failed(&key);
        self.publish(Published {
            key,
            outcome: Err(failure),
            report_once: true,
            specifiers,
        });
    }

    /// Whether the running build is the one the head and rules last read need.
    fn building_live(&self) -> bool {
        self.running.as_ref().is_some_and(|run| {
            self.live.as_ref().is_some_and(|live| {
                run.pin == live.key.pin && run.rules_hash == live.key.rules_hash
            })
        })
    }

    /// The final admission and publication share the owner lock with observations.
    /// A transition after the last compute check therefore cannot publish an old base.
    fn finish_running(&mut self) -> anyhow::Result<()> {
        let running = self.running.take();
        check_base_episode(
            running
                .as_ref()
                .and_then(|run| run.base_cancelled.as_deref()),
        )
    }

    /// Record that `pin`'s own build was asked for (#1313 T10b).
    fn ask_for(&mut self, pin: IndexPin) {
        if !self.asked.contains(&pin) {
            self.asked.push(pin);
        }
    }

    /// Whether a turn skips building `head` for a queued semantic catch-up (#1313 T10b): the
    /// catch-up targets this same head, nothing asked for this head (a read, or a unit of
    /// its catch-up that ended without publishing it), and no unit ended since the turn
    /// sampled `settles`.
    fn defers_for_catchup(&self, head: IndexPin, catchup: Option<IndexPin>, settles: u64) -> bool {
        let asked = self.request.as_ref().map(|request| &request.key);
        let requested = asked.is_some() && asked == self.live.as_ref().map(|live| &live.key);
        catchup == Some(head)
            && !requested
            && !self.asked.contains(&head)
            && self.catchup_settles == settles
    }

    /// Every retained core a build of `key` may start from, newest first (#1313).
    fn bases(&self, key: &CoreKey) -> Vec<Arc<ArchitectureCore>> {
        if self.head != Some(key.pin) {
            return Vec::new();
        }
        let mut bases: Vec<_> = self
            .published
            .iter()
            .filter(|published| {
                published.key.pin.index_generation == key.pin.index_generation
                    && published.key.pin.index_revision < key.pin.index_revision
                    && published.key.rules_hash == key.rules_hash
                    && self.eligible.contains(&published.key)
            })
            .filter_map(|published| published.outcome.as_ref().ok())
            .filter(|core| core.incremental_base_eligible())
            .cloned()
            .collect();
        bases.sort_by_key(|core| std::cmp::Reverse(core.pin.index_revision));
        bases
    }

    /// Whether `building`'s core is being built now.
    fn runs(&self, building: &ArchitectureBuilding) -> bool {
        let rules = building.rules.core_rules();
        self.running.as_ref().is_some_and(|running| {
            running.pin == building.pin && rules.admits(running.rules_hash.as_deref())
        })
    }

    /// Whether the head or its rules are proved to be others now than `building`'s read saw.
    fn replaced(&self, building: &ArchitectureBuilding) -> bool {
        self.live.as_ref().is_some_and(|live| {
            live.supersedes(building.pin, building.rules.core_rules(), building.since)
        })
    }

    /// The one decision about a core Explore found missing. `asked` is the `reads` from which a
    /// waiting question asks: a turn that began later and was declined fails it.
    fn missing(&self, building: &ArchitectureBuilding, asked: Option<u64>) -> Missing {
        let rules = building.rules.core_rules();
        let mapped = || self.mapped(building.pin, building.mappings.as_deref()?);
        if self.answer(building.pin, rules).or_else(mapped).is_some() {
            return Missing::Answered;
        }
        if self.shutdown {
            return Missing::Failed(not_taken());
        }
        if self.replaced(building) {
            return Missing::Replaced;
        }
        if self.runs(building) {
            return Missing::Building(self.running.as_ref().and_then(|run| run.progress));
        }
        let live = self.live.as_ref().is_some_and(|live| {
            live.key.pin == building.pin && rules.admits(live.key.rules_hash.as_deref())
        });
        if let Some(failure) = self.spent.as_ref().filter(|_| live) {
            return Missing::Failed(failure.clone());
        }
        match &self.declined {
            Some((turn, failure)) if asked.is_some_and(|asked| *turn > asked) => {
                Missing::Failed(failure.clone())
            }
            _ => Missing::Building(None),
        }
    }

    /// What `missing` says, and the request for a core that is still to be built. `able`:
    /// whether the owner's thread runs, or could be started. The `bool` is whether the owner has
    /// something new to look at.
    ///
    /// An accepted request stays until its core is published, has failed, or a newer state is
    /// proved. Another question never takes its place, not even one for what the owner
    /// last read: that is older than an accepted state it has not read yet. Nor does it wake the
    /// owner: publishing a revision stops the running build by itself, and an edit of a rules
    /// file wakes the worker, whose next step reads it.
    fn request(
        &mut self,
        building: &ArchitectureBuilding,
        asked: u64,
        able: impl FnOnce(&mut Self) -> bool,
    ) -> (Missing, bool) {
        let missing = self.missing(building, Some(asked));
        if !matches!(missing, Missing::Building(_)) || self.runs(building) {
            return (missing, false);
        }
        if !able(self) {
            return (Missing::Failed(not_taken()), false);
        }
        let key = CoreKey {
            pin: building.pin,
            rules_hash: building.rules.core_rules().hash().map(str::to_owned),
        };
        match &mut self.request {
            Some(request) if request.key != key => (Missing::Unread, false),
            Some(request) => {
                request.read = request.read.max(building.since);
                (missing, false)
            }
            None => {
                self.deferred = self.deferred.filter(|pin| *pin != key.pin);
                self.request = Some(Request {
                    key,
                    since: self.reads,
                    read: building.since,
                });
                // The running turn may have chosen its work already.
                self.hinted |= self.retry_at.is_none();
                (missing, true)
            }
        }
    }

    /// `DaemonState::architecture_overdue` under the owner's lock.
    fn overdue(
        &mut self,
        waited: &ArchitectureBuilding,
        expected: Option<IndexPin>,
        need: impl FnOnce(RulesFile<'_>) -> CoreNeed,
        able: bool,
    ) -> (Option<Overdue>, bool) {
        let Some(live) = self.live.as_ref().filter(|_| !self.shutdown) else {
            return (None, false);
        };
        let pin = live.key.pin;
        if !self.replaced(waited) {
            let rules = waited.rules.core_rules();
            let ended = pin == waited.pin
                && rules.admits(live.key.rules_hash.as_deref())
                && matches!(self.missing(waited, None), Missing::Answered);
            return (ended.then_some(Overdue::Ended), false);
        }
        if expected.is_some_and(|expected| expected != pin) {
            return (Some(Overdue::Moved(pin)), false);
        }
        let need = need(live.rules());
        if matches!(need, CoreNeed::No | CoreNeed::Unknown) {
            return (None, false);
        }
        let now = ArchitectureBuilding {
            pin,
            progress: None,
            rules: CoreRules::Exactly(live.key.rules_hash.as_deref()).into(),
            proposal: None,
            since: Some(live.read),
            mappings: (need == CoreNeed::Mapped).then(|| live.specifiers.clone()),
        };
        match self.request(&now, self.reads, |_| able) {
            (Missing::Building(progress), wake) => (
                Some(Overdue::Building(ArchitectureBuilding { progress, ..now })),
                wake,
            ),
            (_, wake) => (None, wake),
        }
    }

    /// Begin the turn that is due, if one is.
    fn begin_turn(&mut self, now: Instant) -> Option<u64> {
        if !self.hinted && self.retry_at.is_none_or(|at| at > now) {
            return None;
        }
        self.hinted = false;
        self.retry_at = None;
        self.stepping = true;
        self.reads += 1;
        Some(self.reads)
    }

    /// The turn that began at `turn` could not read the head, in the read counted as `read`.
    fn look_failed(&mut self, turn: u64, read: u64, error: &anyhow::Error) {
        let failure = CoreFailure::of(error);
        if self.live.as_ref().is_some_and(|live| live.read > read) {
            // A later read did, so this failure says nothing of what it found.
            self.hinted = true;
        } else if contention(error) {
            self.retry_later(true, |state| state.decline(turn, failure));
        } else {
            self.decline(turn, failure);
        }
    }

    /// Record the head and rules a turn read, and choose what it does for that head. `None`: a
    /// later read has found others, so nothing is decided for these. `catchup` is the head of a
    /// queued catch-up, and `settles` the count of ended ones from before the read.
    fn choose_head(
        &mut self,
        live: Live,
        catchup: Option<IndexPin>,
        settles: u64,
        wanted: bool,
    ) -> Option<HeadTurn> {
        let head = live.key.pin;
        if !self.observe(live) {
            self.hinted = true;
            return None;
        }
        self.head = Some(head);
        self.asked.retain(|pin| {
            pin.index_generation == head.index_generation
                && pin.index_revision >= head.index_revision
        });
        let due = self.unanswered() && wanted;
        // Once its attempts are used up, the head waits for the next series.
        let needed = due && self.spent.is_none() && !self.shutdown;
        let defer = needed && self.defers_for_catchup(head, catchup, settles);
        if defer {
            self.deferred = Some(head);
        }
        let build = needed && !defer;
        if build && self.later_due() {
            // One build: its quick retries were used up before it was published.
            self.retries = CONTENTION_RETRIES;
        }
        Some(HeadTurn { due, build, defer })
    }

    /// The build of `key` ended as `built`. What a later read ended outranks that, but not an
    /// earlier give-way or stop. Also whether a later read found something else.
    fn end_build<T>(
        &mut self,
        key: &CoreKey,
        built: anyhow::Result<T>,
    ) -> (anyhow::Result<T>, bool) {
        let moved = self.moved(key);
        let finished = self.finish_running();
        let built = if built.as_ref().is_err_and(cancelled) {
            built
        } else if moved && built.is_ok() {
            // A step read other rules after that last read: the core of the old ones must not
            // take the place of a published core of theirs.
            Err(anyhow::anyhow!("cancelled: architecture rules superseded"))
        } else {
            // Episode cancellation outranks a carried integrity or contention error.
            finished.and(built)
        };
        (built, moved)
    }

    /// Publish what `end_build` left, or schedule and charge another attempt, in the step that
    /// found `key` still current. Whether something was published.
    fn settle_build(
        &mut self,
        key: CoreKey,
        specifiers: Vec<crate::architecture_inputs::SpecifierMapping>,
        built: anyhow::Result<Arc<ArchitectureCore>>,
        moved: bool,
    ) -> bool {
        // The precedence `kept` follows: a stop, then contention, then a repeating failure.
        let published = match built {
            Ok(core) => {
                self.retries = 0;
                if self.live.as_ref().is_some_and(|live| live.key == key) {
                    self.later = None;
                }
                Ok(core)
            }
            Err(error) if cancelled(&error) || moved => {
                // Look again: the head may have moved.
                self.hinted = true;
                return false;
            }
            Err(error) if CoreFailure::repeats(&error) && !contention(&error) => {
                Err(CoreFailure::of(&error))
            }
            Err(error) if contention(&error) || self.retries < CONTENTION_RETRIES => {
                let current = self.live.as_ref().is_some_and(|live| live.key == key);
                self.retry_later(current, |state| {
                    state.attempts_spent(&key, CoreFailure::of(&error));
                });
                return false;
            }
            Err(error) => {
                self.publish_passing(key, CoreFailure::of(&error), specifiers);
                self.hinted = true;
                return true;
            }
        };
        self.publish(Published {
            key,
            outcome: published,
            report_once: false,
            specifiers,
        });
        // Look again: the head may have moved, and an older revision may be waiting its turn.
        self.hinted = true;
        true
    }

    /// A failed attempt is made again on a bound. A hint that came meanwhile waits for it too if
    /// the attempt was at the `current` head and rules; after one at an older revision or a
    /// proposal it may be for those, and is due at once. `spent` records the failure once the
    /// attempts are used up.
    fn retry_later(&mut self, current: bool, spent: impl FnOnce(&mut Self)) {
        if self.retries < CONTENTION_RETRIES {
            self.retries += 1;
            self.retry_at = Some(Instant::now() + CONTENTION_RETRY);
            self.hinted &= !current;
        } else {
            spent(self);
        }
    }

    /// Record what a worker step read. Whether the owner has a build to make that it is not
    /// making.
    fn step_read(&mut self, live: Live) -> bool {
        self.observe(live);
        self.owed() && !self.building_live()
    }

    fn answer(&self, pin: IndexPin, rules: CoreRules<'_>) -> Option<&Published> {
        self.published.iter().find(|p| p.answers(pin, rules))
    }

    /// The newest outcome of `pin` built through `mappings`, under any rules, but not a failure
    /// that may pass.
    fn mapped(
        &self,
        pin: IndexPin,
        mappings: &[crate::architecture_inputs::SpecifierMapping],
    ) -> Option<&Published> {
        self.published
            .iter()
            .find(|p| p.key.pin == pin && p.specifiers == mappings && !p.report_once)
    }
    /// The owner has seen a newer head than `pin`, and no page asked it for `pin`.
    fn passed(&self, pin: IndexPin) -> bool {
        self.older.as_ref().is_none_or(|older| older.pin != pin)
            && self.head.is_some_and(|head| {
                head.index_generation != pin.index_generation
                    || head.index_revision > pin.index_revision
            })
    }
    /// The head's core stays; a page's older revision takes the other place.
    fn publish(&mut self, published: Published) {
        self.settle_request(&published.key);
        if self.older.as_ref() == Some(&published.key) {
            self.older = None;
        }
        self.eligible.retain(|key| key.pin != published.key.pin);
        if published
            .outcome
            .as_ref()
            .is_ok_and(|core| core.incremental_base_eligible())
        {
            self.eligible.push(published.key.clone());
        }
        self.published.retain(|p| p.key.pin != published.key.pin);
        self.published.insert(0, published);
        if self.published.len() > PUBLISHED_CORES {
            let head = self.head;
            let evicted = self.published.iter().rposition(|p| Some(p.key.pin) != head);
            self.published.remove(evicted.unwrap_or(PUBLISHED_CORES));
        }
        self.eligible
            .retain(|key| self.published.iter().any(|p| p.key == *key));
    }
    /// Ask the owner to look again. A retry that is due keeps its bound, so a stream of hints
    /// and reads cannot turn it into a hot loop or stop a fault from being reported; a retry
    /// budget that ran out starts over.
    fn ask(&mut self) {
        if self.retry_at.is_some() {
            return;
        }
        self.hinted = true;
        self.spent = None;
        if self.running.is_none() && self.retries >= CONTENTION_RETRIES {
            self.retries = 0;
        }
    }
}

#[cfg(feature = "test-support")]
type TestHook = Arc<dyn Fn(&'static str) + Send + Sync>;

/// One owner operation, including attempts that stopped without a publication.
#[cfg(feature = "test-support")]
#[derive(Clone, Debug)]
pub struct ArchitectureAttempt {
    pub pin: IndexPin,
    pub base: Option<IndexPin>,
    pub path: ArchitectureBuildPath,
    pub semantic_sources: Vec<crate::native_records::DocumentKey>,
    /// Fresh commits of Retry when present, otherwise Candidate; never worker progress.
    pub measured_sources: Vec<crate::native_records::DocumentKey>,
    /// The same compute branch. Its accounting is complete only when that branch's
    /// execution trace has `references: Some(...)`; invocation keys are always actual.
    pub references: crate::references::ReferenceReplayTrace,
    /// Actual invocation/commit observations, including incomplete branches.
    pub executions:
        std::collections::BTreeMap<ArchitectureExecutionBranch, ArchitectureExecutionTrace>,
    pub progress: Vec<ArchitectureProgress>,
    /// The documents the candidate's Read A read rather than took from kept documents.
    pub native_reads: Vec<crate::native_records::DocumentKey>,
    pub full_retries: usize,
    pub compared: bool,
    pub published: bool,
}

pub(crate) struct ArchitectureOwner {
    state: Mutex<OwnerState>,
    /// The native documents of the last build's Read A, for the next one (#1315). Only the
    /// owner's own builds use it; an oracle or a full retry reads every document.
    kept: crate::architecture_core::KeptSlot,
    changed: Condvar,
    /// The runtime closed: stop the running build.
    stop: AtomicBool,
    /// A worker step finished during the build, so the head may have moved.
    head_may_have_moved: AtomicBool,
    #[cfg(feature = "test-support")]
    test_hook: Mutex<Option<TestHook>>,
    #[cfg(feature = "test-support")]
    builds: std::sync::atomic::AtomicUsize,
    #[cfg(feature = "test-support")]
    browser_wait: Mutex<Option<Duration>>,
    /// Build only once a read asks, as before #798.
    #[cfg(feature = "test-support")]
    on_demand: AtomicBool,
    /// Verify mode (#1301): on unless a test turns it off.
    #[cfg(feature = "test-support")]
    verify: AtomicBool,
    /// The path each build that published took, oldest first (#1301).
    #[cfg(feature = "test-support")]
    paths: Mutex<Vec<(IndexPin, crate::architecture_core::ArchitectureBuildPath)>>,
    /// Builds verify mode compared with a full build.
    #[cfg(feature = "test-support")]
    verified: std::sync::atomic::AtomicUsize,
    /// The next later admission of a build fails with this integrity fault.
    #[cfg(feature = "test-support")]
    admission_fault: Mutex<Option<String>>,
    #[cfg(feature = "test-support")]
    attempts: Mutex<Vec<ArchitectureAttempt>>,
    #[cfg(feature = "test-support")]
    fault: Mutex<Option<(&'static str, String)>>,
    #[cfg(feature = "test-support")]
    mismatch: Mutex<Option<String>>,
    #[cfg(feature = "test-support")]
    differences: Mutex<Vec<String>>,
    #[cfg(feature = "test-support")]
    work_limit: Mutex<Option<crate::references::ReferenceWorkLimitForTests>>,
    #[cfg(feature = "test-support")]
    execution_hook: Mutex<Option<ArchitectureExecutionHook>>,
}

impl ArchitectureOwner {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            kept: Arc::default(),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
            head_may_have_moved: AtomicBool::new(false),
            #[cfg(feature = "test-support")]
            test_hook: Mutex::new(None),
            #[cfg(feature = "test-support")]
            builds: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(feature = "test-support")]
            browser_wait: Mutex::new(None),
            #[cfg(feature = "test-support")]
            on_demand: AtomicBool::new(false),
            #[cfg(feature = "test-support")]
            verify: AtomicBool::new(true),
            #[cfg(feature = "test-support")]
            paths: Mutex::default(),
            #[cfg(feature = "test-support")]
            verified: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(feature = "test-support")]
            admission_fault: Mutex::default(),
            #[cfg(feature = "test-support")]
            attempts: Mutex::default(),
            #[cfg(feature = "test-support")]
            fault: Mutex::default(),
            #[cfg(feature = "test-support")]
            mismatch: Mutex::default(),
            #[cfg(feature = "test-support")]
            differences: Mutex::default(),
            #[cfg(feature = "test-support")]
            work_limit: Mutex::default(),
            #[cfg(feature = "test-support")]
            execution_hook: Mutex::default(),
        })
    }

    /// Whether the owner builds `state`'s head now. In production it always does (#798).
    fn wanted(&self, _state: &OwnerState) -> bool {
        #[cfg(feature = "test-support")]
        if self.on_demand.load(Ordering::Acquire) {
            return _state.demanded;
        }
        true
    }

    pub(super) fn shut_down(&self) {
        let mut state = self.state.lock().unwrap();
        state.shutdown = true;
        self.stop.store(true, Ordering::Release);
        drop(state);
        self.changed.notify_all();
    }

    /// The owner has something new to look at, also during a build.
    fn wake(&self) {
        self.head_may_have_moved.store(true, Ordering::Release);
        self.changed.notify_all();
    }

    fn hook(&self, _point: &'static str) {
        #[cfg(feature = "test-support")]
        {
            let hook = self.test_hook.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook(_point);
            }
        }
    }

    fn run(self: Arc<Self>, daemon: Weak<DaemonState>) {
        loop {
            let turn = {
                let mut state = self.state.lock().unwrap();
                loop {
                    if state.shutdown {
                        return;
                    }
                    if let Some(turn) = state.begin_turn(Instant::now()) {
                        break turn;
                    }
                    state = match state.retry_at {
                        Some(at) => {
                            let wait = at.saturating_duration_since(Instant::now());
                            self.changed.wait_timeout(state, wait).unwrap().0
                        }
                        None => self.changed.wait(state).unwrap(),
                    };
                }
            };
            let Some(daemon) = daemon.upgrade() else {
                return;
            };
            let step = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                daemon.architecture_step(&self, turn);
            }));
            if step.is_err() {
                self.build_panicked(&daemon);
            }
            {
                let mut state = self.state.lock().unwrap();
                state.settle_turn(turn);
                state.stepping = false;
            }
            self.changed.notify_all();
            // The turn ended: a settled wait in a test samples the owner again.
            daemon.note_state_change();
        }
    }

    /// A turn panicked. The failure of its build, if one ran, is published as any other that may
    /// pass: only when a read finds the head and rules it was built from still current, and
    /// nothing ended the episode of the base it borrowed (#1877).
    fn build_panicked(&self, daemon: &DaemonState) {
        let running = self.state.lock().unwrap().running.as_ref().map(|running| {
            let key = CoreKey {
                pin: running.pin,
                rules_hash: running.rules_hash.clone(),
            };
            (key, running.specifiers.clone())
        });
        if let Some((key, specifiers)) = running {
            // A panic in this read must not end the owner's thread.
            let current = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                daemon.architecture_current_rules(&key)
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("cancelled: architecture rules not read")));
            let mut state = self.state.lock().unwrap();
            let moved = state.moved(&key);
            let ended = state.finish_running().is_err();
            if moved || ended {
                // Look again: this was a build of an old input.
                state.hinted = true;
            } else if current.is_ok() {
                state.publish_passing(key, CoreFailure::panicked(), specifiers);
            } else {
                state.attempt_unread(&key);
            }
        }
        self.changed.notify_all();
    }

    /// Test support records the path of each build the owner publishes (#1301).
    fn published_build(&self, _pin: IndexPin, _path: ArchitectureBuildPath) {
        #[cfg(feature = "test-support")]
        self.paths.lock().unwrap().push((_pin, _path));
    }

    fn verifying(&self) -> bool {
        #[cfg(feature = "test-support")]
        if self.verify.load(Ordering::Acquire) {
            return true;
        }
        verify_value(std::env::var_os("TRELLIS_ARCHITECTURE_VERIFY").as_deref())
    }

    /// Count a read of head and rules that begins now.
    fn begin_read(&self) -> u64 {
        let mut state = self.state.lock().unwrap();
        state.reads += 1;
        state.reads
    }
}

/// Dropping the runtime ends its owner thread, which only holds a weak reference to it.
pub(super) struct ArchitectureHandle(pub(super) Arc<ArchitectureOwner>);
impl Drop for ArchitectureHandle {
    fn drop(&mut self) {
        self.0.shut_down();
    }
}

/// A failure of the owner that it tries again by itself, for Explore.
fn may_pass(failure: &CoreFailure) -> anyhow::Error {
    BuildMayPass(format!("{:#}", failure.error())).into()
}

/// Why the owner takes no work: its checkout is released, or its thread could not start.
fn not_taken() -> CoreFailure {
    CoreFailure::of(&anyhow::anyhow!("index_not_ready: checkout released"))
}

/// A stopped build: given way, superseded, retired or not admitted. Nothing of it is
/// published, whatever cause it carries.
fn cancelled(error: &anyhow::Error) -> bool {
    error.to_string().starts_with("cancelled")
}

/// A failure the owner keeps as its revision's answer, with the precedence of a turn's own
/// outcome: never a stop or contention, even over a cause that would repeat.
fn kept(error: &anyhow::Error) -> bool {
    !cancelled(error) && !contention(error) && CoreFailure::repeats(error)
}

/// A boundary read cannot turn an already stopped operation into a contention retry.
fn recheck_build(
    built: anyhow::Result<ArchitectureCore>,
    recheck: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<ArchitectureCore> {
    if built
        .as_ref()
        .is_err_and(|error| cancelled(error) || contention(error))
    {
        built
    } else {
        recheck().and(built)
    }
}

fn verify_value(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

struct BuildRecord {
    path: ArchitectureBuildPath,
    /// The retained core the plan chose to build on (#1313).
    base: Option<IndexPin>,
    semantic_sources: Vec<crate::native_records::DocumentKey>,
    native_reads: Vec<crate::native_records::DocumentKey>,
    references: Mutex<crate::references::ReferenceReplayTrace>,
    full_retries: usize,
    compared: bool,
    #[cfg(feature = "test-support")]
    fault: Mutex<Option<(&'static str, String)>>,
    #[cfg(feature = "test-support")]
    mismatch: Mutex<Option<String>>,
    #[cfg(feature = "test-support")]
    execution_hook: Option<ArchitectureExecutionHook>,
    #[cfg(feature = "test-support")]
    executions:
        std::collections::BTreeMap<ArchitectureExecutionBranch, Arc<ArchitectureExecutionObserver>>,
}
impl Default for BuildRecord {
    fn default() -> Self {
        Self {
            path: ArchitectureBuildPath::Full(FullReason::NoBase),
            base: None,
            semantic_sources: Vec::new(),
            native_reads: Vec::new(),
            references: Mutex::default(),
            full_retries: 0,
            compared: false,
            #[cfg(feature = "test-support")]
            fault: Mutex::default(),
            #[cfg(feature = "test-support")]
            mismatch: Mutex::default(),
            #[cfg(feature = "test-support")]
            execution_hook: None,
            #[cfg(feature = "test-support")]
            executions: Default::default(),
        }
    }
}

impl BuildRecord {
    #[cfg(feature = "test-support")]
    fn execution_scope(
        &mut self,
        branch: ArchitectureExecutionBranch,
    ) -> ArchitectureExecutionScope {
        let observer = ArchitectureExecutionObserver::new(branch, self.execution_hook.clone());
        let scope = observer.enter();
        self.executions.insert(branch, observer);
        scope
    }

    fn fault(&self, _point: &'static str) -> anyhow::Result<()> {
        #[cfg(feature = "test-support")]
        {
            // A fault of `every` stage lasts, so the full build that an incremental failure
            // falls back to fails too.
            let fault = self.fault.lock().unwrap().clone();
            if let Some(("every", message)) = fault {
                return Err(fault_error(message));
            }
            injected_fault(&self.fault, _point)?;
        }
        Ok(())
    }
}

#[cfg(feature = "test-support")]
fn fault_error(message: String) -> anyhow::Error {
    if message.starts_with("storage_busy:") {
        return crate::store::topology::StorageBusy.into();
    }
    anyhow::anyhow!("{message}")
}

/// Fail with the fault a test set for `at`, once.
#[cfg(feature = "test-support")]
fn injected_fault(
    fault: &Mutex<Option<(&'static str, String)>>,
    at: &'static str,
) -> anyhow::Result<()> {
    let mut fault = fault.lock().unwrap();
    if fault.as_ref().is_some_and(|(point, _)| *point == at) {
        return Err(fault_error(fault.take().unwrap().1));
    }
    Ok(())
}

/// Contention, anywhere in the chain, so that context added on the way does not make it an
/// ordinary fault (#1877). A busy store is recognised by type; the store reports an index that
/// is not ready by its code alone.
fn contention(error: &anyhow::Error) -> bool {
    crate::store::transient_storage_contention(error)
        || error
            .chain()
            .any(|cause| cause.to_string().starts_with("index_not_ready"))
}

impl DaemonState {
    /// A coalescing hint after a worker step or a rules edit: no SQLite and no wait. Every
    /// active runtime's owner builds each new head, rules file or not, so the first read after
    /// an activation or a publication usually finds its core published (#798).
    pub fn architecture_hint(self: &Arc<Self>) {
        let mut state = self.architecture.0.state.lock().unwrap();
        self.hint_locked(&mut state);
        drop(state);
        self.architecture.0.changed.notify_all();
    }

    fn hint_locked(self: &Arc<Self>, state: &mut OwnerState) {
        let owner = &self.architecture.0;
        if !state.thread_started && !owner.wanted(state) {
            return;
        }
        owner.head_may_have_moved.store(true, Ordering::Release);
        state.ask();
        self.start_architecture_owner(state);
    }

    /// After a worker step: hint the owner when the published head and its rules have no core
    /// to answer them (`OwnerState::owed`), unless that build is running. A step with nothing
    /// owed then adds no turn, and no lease a retirement would wait for (#798). An owed build
    /// that contention keeps stopping gets one more bounded round of retries from each step; a
    /// published failure that may pass gets one build whenever it is due (`Later`).
    /// A runtime that is retiring, closing or closed, or has no readable head, has nothing to
    /// build, and this reads nothing from it.
    /// When contention stops that comparison, the owner is hinted anyway: its turn makes the
    /// same one, and retries contention on its own bound. The wake that led here is spent, so
    /// a rules file change would otherwise wait for the next timed step (#1865).
    pub(crate) fn architecture_hint_after_step(self: &Arc<Self>) {
        use super::RuntimePhase;
        if matches!(
            self.runtime_phase(),
            RuntimePhase::RetireRequested | RuntimePhase::Closing | RuntimePhase::Retired
        ) {
            return;
        }
        let read = || {
            #[cfg(feature = "test-support")]
            injected_fault(&self.architecture.0.fault, "step_read")?;
            let read = self.architecture.0.begin_read();
            let response = self.store.evidence_response_daemon_local()?;
            let rules = response.owner_rules_at(None);
            let live = Live::new(read, response.selected_pin(None)?, &rules);
            response.finish(live)
        };
        let live = match read() {
            Ok(live) => live,
            Err(error) => {
                if crate::store::transient_storage_contention(&error) {
                    self.architecture_hint();
                }
                return;
            }
        };
        // The head is recorded and its turn submitted under one lock, so the settled wait
        // never sees the head recorded with no turn due.
        let mut state = self.architecture.0.state.lock().unwrap();
        if !state.step_read(live) {
            return;
        }
        self.hint_locked(&mut state);
        drop(state);
        self.architecture.0.changed.notify_all();
    }

    /// A semantic catch-up unit ended (#1313 T10b). When the owner skipped the head's build
    /// for that catch-up, it looks again now: a published catch-up moved the head, and one
    /// that did not publish leaves this head to build.
    pub(crate) fn architecture_catchup_unit_ended(self: &Arc<Self>, published: bool) {
        let mut state = self.architecture.0.state.lock().unwrap();
        state.catchup_settles = state.catchup_settles.wrapping_add(1);
        let Some(head) = state.deferred.take() else {
            return;
        };
        if !published {
            state.ask_for(head);
        }
        self.hint_locked(&mut state);
        drop(state);
        self.architecture.0.changed.notify_all();
    }

    /// Build `pin` even while a semantic catch-up of it is queued, as when a unit of that
    /// catch-up ended without publishing it: for fixtures that drive catch-up themselves and
    /// ask for the native head's own core.
    #[cfg(feature = "test-support")]
    pub fn architecture_decline_catchup_for_tests(self: &Arc<Self>, pin: IndexPin) {
        let mut state = self.architecture.0.state.lock().unwrap();
        state.ask_for(pin);
        if state.deferred.take().is_some() {
            self.hint_locked(&mut state);
        }
        drop(state);
        self.architecture.0.changed.notify_all();
    }

    /// Whether the owner's thread runs, started now if it did not.
    fn start_architecture_owner(self: &Arc<Self>, state: &mut OwnerState) -> bool {
        if state.thread_started {
            return true;
        }
        #[cfg(feature = "test-support")]
        if injected_fault(&self.architecture.0.fault, "spawn").is_err() {
            return false;
        }
        let owner = self.architecture.0.clone();
        let daemon = Arc::downgrade(self);
        if std::thread::Builder::new()
            .name("trellis-architecture".into())
            .spawn(move || owner.run(daemon))
            .is_ok()
        {
            state.thread_started = true;
        }
        state.thread_started
    }

    /// Release `state` for one bounded wait on the owner, then look at the waiter's `check`.
    /// Waiting holds no lease or read transaction: callers wait before they admit their read.
    fn wait_for_owner<'a>(
        &'a self,
        state: std::sync::MutexGuard<'a, OwnerState>,
        remaining: Duration,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<std::sync::MutexGuard<'a, OwnerState>> {
        let owner = &self.architecture.0;
        let wait = remaining.min(CHECK_WHILE_WAITING);
        drop(owner.changed.wait_timeout(state, wait).unwrap().0);
        check()?;
        Ok(owner.state.lock().unwrap())
    }

    /// The core for `pin`, waiting at most `wait` for the owner. `rules_hash` is the file a
    /// rule read needs. `Err` is the published failure, the caller's `check` failure or
    /// `ArchitectureBuilding`.
    pub(crate) fn architecture_core(
        self: &Arc<Self>,
        pin: IndexPin,
        rules: CoreRules<'_>,
        wait: Duration,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<Arc<ArchitectureCore>> {
        self.architecture_outcome(pin, rules, wait, check, true)
    }

    /// #1131: the outcome of `pin` for a read that resolves references through `mappings`.
    /// Under one owner lock it takes the newest published outcome, core or kept failure, whose
    /// build used exactly those mappings, under any rules file. Otherwise it takes what
    /// `otherwise` answers: the current file's outcome, or no file's, whose key an outcome
    /// built through other mappings never has.
    pub(crate) fn architecture_core_mapped(
        self: &Arc<Self>,
        pin: IndexPin,
        mappings: &[crate::architecture_inputs::SpecifierMapping],
        otherwise: CoreRules<'_>,
        wait: Duration,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<Arc<ArchitectureCore>> {
        let owner = &self.architecture.0;
        {
            let mut state = owner.state.lock().unwrap();
            if let Some(index) = state
                .published
                .iter()
                .position(|published| published.key.pin == pin && published.specifiers == mappings)
            {
                let published = &state.published[index];
                let result = match &published.outcome {
                    Ok(core) => Ok(core.clone()),
                    Err(failure) => Err(failure.error()),
                };
                if published.report_once {
                    state.published.retain(|p| p.key.pin != pin);
                }
                return result;
            }
        }
        // With the lock released: a test publishes an outcome of other mappings here.
        owner.hook("architecture_mapped_lookup_missed");
        self.architecture_outcome(pin, otherwise, wait, check, true)
    }

    /// #1375 part 3: the core of `pin` under `rules` for a hook turn to borrow, waiting at most
    /// `wait` for the owner, which it asks for one as a read does. `None` when the owner has no
    /// such core by then. Unlike a read, it never takes a failure reported once from the next
    /// read.
    pub(crate) fn architecture_core_to_borrow(
        self: &Arc<Self>,
        pin: IndexPin,
        rules: CoreRules<'_>,
        wait: Duration,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) -> Option<Arc<ArchitectureCore>> {
        self.architecture_outcome(pin, rules, wait, check, false)
            .ok()
    }

    /// Wait for what `architecture_core` would answer, leaving any failure to that read.
    pub(crate) fn architecture_wait(
        self: &Arc<Self>,
        pin: IndexPin,
        rules: CoreRules<'_>,
        wait: Duration,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) {
        let _ = self.architecture_outcome(pin, rules, wait, check, false);
    }

    /// After an admitted read found `building`'s core still being computed and ended (#1252):
    /// wait at most `wait` on the owner, holding no lease or read. When the owner has passed
    /// the pin (the head moved), the answer is the core of the head it moved to, with the
    /// same rules, whatever was published for the passed pin meanwhile: the caller waits for
    /// that core in turn instead of admitting a read that would only find it building too
    /// (#1329). Otherwise `None` when a new read should be admitted, because the core or its
    /// kept failure is published or `check` failed, and else the core still building, with
    /// its progress now.
    pub(crate) fn architecture_still_building(
        self: &Arc<Self>,
        building: &ArchitectureBuilding,
        wait: Duration,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) -> Option<ArchitectureBuilding> {
        if building.proposal.is_some() {
            return self.architecture_proposal_still_building(building, wait, check);
        }
        let pin = building.pin;
        let rules = building.rules.core_rules();
        let outcome = self.architecture_outcome(pin, rules, wait, check, false);
        // The passed pin first: its own outcome, published before the head moved, answers
        // no read the caller could be admitted for now.
        let state = self.architecture.0.state.lock().unwrap();
        if let Some(head) = state.head.filter(|_| state.passed(pin)) {
            return Some(ArchitectureBuilding {
                proposal: None,
                since: None,
                mappings: None,
                pin: head,
                progress: state
                    .running
                    .as_ref()
                    .filter(|running| {
                        running.pin == head && rules.admits(running.rules_hash.as_deref())
                    })
                    .and_then(|running| running.progress),
                rules: building.rules.clone(),
            });
        }
        drop(state);
        outcome.err()?.downcast::<ArchitectureBuilding>().ok()
    }

    fn architecture_outcome(
        self: &Arc<Self>,
        pin: IndexPin,
        rules: CoreRules<'_>,
        wait: Duration,
        check: &mut impl FnMut() -> anyhow::Result<()>,
        answering: bool,
    ) -> anyhow::Result<Arc<ArchitectureCore>> {
        let owner = &self.architecture.0;
        let deadline = Instant::now() + wait;
        let mut state = owner.state.lock().unwrap();
        #[cfg(feature = "test-support")]
        {
            state.demanded = true;
        }
        let mut submitted = false;
        let mut waiting = false;
        loop {
            if let Some(published) = state.answer(pin, rules) {
                let result = match &published.outcome {
                    Ok(core) => Ok(core.clone()),
                    Err(failure) => Err(failure.error()),
                };
                if published.report_once && answering {
                    state.published.retain(|p| p.key.pin != pin);
                }
                return result;
            }
            let running = state.running.as_ref().filter(|running| {
                running.pin == pin && rules.admits(running.rules_hash.as_deref())
            });
            let progress = running.and_then(|running| running.progress);
            if running.is_none() && !submitted {
                submitted = true;
                // A read of a head whose catch-up is queued wants that head's own core: the
                // owner builds it rather than wait for the catch-up (#1313 T10b, #934).
                state.ask_for(pin);
                if state.deferred == Some(pin) {
                    state.deferred = None;
                }
                state.ask();
                self.start_architecture_owner(&mut state);
                owner.changed.notify_all();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            // The head moved past this pin, so no build is coming: the caller reads again.
            if remaining.is_zero() || state.passed(pin) {
                return Err(ArchitectureBuilding {
                    pin,
                    progress,
                    rules: rules.into(),
                    proposal: None,
                    since: None,
                    mappings: None,
                }
                .into());
            }
            if state.shutdown {
                anyhow::bail!("index_not_ready: checkout released");
            }
            if !waiting {
                waiting = true;
                owner.hook("architecture_read_waiting");
            }
            state = self.wait_for_owner(state, remaining, check)?;
        }
    }

    /// Ask the owner for an older retained revision a page is showing, after the head.
    pub(crate) fn architecture_request_older(
        self: &Arc<Self>,
        pin: IndexPin,
        rules: CoreRules<'_>,
    ) {
        let mut state = self.architecture.0.state.lock().unwrap();
        state.older = Some(CoreKey {
            pin,
            rules_hash: rules.hash().map(str::to_owned),
        });
        state.older_submission += 1;
    }

    /// How many reads of the head and its rules have begun: an Explore read takes it before it
    /// is admitted (`architecture_published`).
    pub(crate) fn architecture_reads(&self) -> u64 {
        self.architecture.0.state.lock().unwrap().reads
    }

    /// `OwnerState::request` for a question that can wait for the lock. It need not look for a
    /// retirement: no checkout is released while an MCP session is attached to it, and the lease
    /// the call was admitted with ended an earlier one.
    fn request_missing(
        self: &Arc<Self>,
        state: &mut OwnerState,
        building: &ArchitectureBuilding,
        asked: u64,
    ) -> Missing {
        #[cfg(feature = "test-support")]
        {
            state.demanded = true;
        }
        let (missing, wake) = state.request(building, asked, |state| {
            self.start_architecture_owner(state)
        });
        if wake {
            self.architecture.0.wake();
        }
        missing
    }

    /// An exact captured-configuration outcome, without waiting for work. Unlike the optional
    /// metrics lookup, a published failure remains a typed failure. `before` is
    /// `architecture_reads` from before the read was admitted. With `ask`, a missing core is
    /// asked for under the same lock (#2182); otherwise the wait for it asks. A read that uses no
    /// rules part passes its `mappings`: any outcome of `pin` built through them answers it, but
    /// for a failure that may pass, which answers only for its own rules.
    pub(crate) fn architecture_published(
        self: &Arc<Self>,
        pin: IndexPin,
        (rules, mappings): (
            CoreRules<'_>,
            Option<&[crate::architecture_inputs::SpecifierMapping]>,
        ),
        before: u64,
        ask: bool,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<Arc<ArchitectureCore>> {
        let mut state = self.architecture.0.state.lock().unwrap();
        check()?;
        let mapped = mappings.and_then(|mappings| state.mapped(pin, mappings));
        if let Some(published) = mapped.or_else(|| state.answer(pin, rules)) {
            return match &published.outcome {
                Ok(core) => Ok(core.clone()),
                Err(failure) if published.report_once => Err(may_pass(failure)),
                Err(failure) => Err(failure.error()),
            };
        }
        if state.shutdown {
            anyhow::bail!("index_not_ready: checkout released");
        }
        let mut building = ArchitectureBuilding {
            pin,
            progress: None,
            rules: rules.into(),
            proposal: None,
            since: Some(before),
            mappings: mappings.map(<[_]>::to_vec),
        };
        let missing = if ask {
            let asked = state.reads;
            self.request_missing(&mut state, &building, asked)
        } else {
            state.missing(&building, None)
        };
        match missing {
            Missing::Failed(failure) => return Err(may_pass(&failure)),
            Missing::Building(progress) => building.progress = progress,
            // The caller reads again without a wait.
            Missing::Answered | Missing::Replaced | Missing::Unread => building.since = None,
        }
        Err(building.into())
    }

    /// An Explore question's wait for a core it found missing, which it asks the owner for
    /// (#2182). The caller has released its admission first. `None`: read again, as something is
    /// published, the head or its rules are others, or `check` failed. `Some`: out of time, and
    /// the build runs or is due. `Err`: the owner's failure.
    pub(crate) fn architecture_explore_wait(
        self: &Arc<Self>,
        building: &ArchitectureBuilding,
        wait: Duration,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<Option<ArchitectureBuilding>> {
        let deadline = Instant::now() + wait;
        let owner = &self.architecture.0;
        let mut state = owner.state.lock().unwrap();
        let asked = state.reads;
        loop {
            // Under the lock: a cancelled question asks for nothing.
            if check().is_err() {
                return Ok(None);
            }
            let progress = match self.request_missing(&mut state, building, asked) {
                Missing::Answered | Missing::Replaced => return Ok(None),
                Missing::Failed(failure) => return Err(may_pass(&failure)),
                Missing::Building(progress) => Some(progress),
                Missing::Unread => None,
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(progress.map(|progress| ArchitectureBuilding {
                    progress,
                    ..building.clone()
                }));
            }
            owner.hook("architecture_published_waiting");
            state = match self.wait_for_owner(state, remaining, check) {
                Ok(state) => state,
                Err(_) => return Ok(None),
            };
        }
    }

    /// What a call answers that waited for `waited` and whose new read has not finished at the
    /// deadline (#2182): when the head or its rules are proved to be others since, from what the
    /// owner observed of them, and otherwise only that the build has ended (#2135). `need` is
    /// what the question needs under a rules file.
    ///
    /// The coordinator asks at the send, where nothing may wait, so the owner's lock is tried
    /// once. The owner's own state is the only witness: whether the build is missing, and the
    /// request for it, must be one step, which no published copy of the state can give. A busy
    /// lock proves nothing, and the call is then `deadline_exceeded`.
    pub(crate) fn architecture_overdue(
        &self,
        waited: &ArchitectureBuilding,
        expected: Option<IndexPin>,
        need: impl FnOnce(RulesFile<'_>) -> CoreNeed,
    ) -> Option<Overdue> {
        use super::RuntimePhase;
        // What a closing index's owner last read says nothing of an index created after it. The
        // guard stays until the decision is made: otherwise closing could begin in between, and
        // the owner record a head that this runtime never accepted work for.
        let runtime = self.runtime.try_lock().ok()?;
        if matches!(
            RuntimePhase::of(&runtime),
            RuntimePhase::Closing | RuntimePhase::Retired
        ) {
            return None;
        }
        let mut state = self.architecture.0.state.try_lock().ok()?;
        let able = state.thread_started;
        #[cfg(feature = "test-support")]
        {
            state.demanded = true;
        }
        let (answer, wake) = state.overdue(waited, expected, need, able);
        if wake {
            self.architecture.0.wake();
        }
        answer
    }

    /// A published core for `pin`, or one that a running build finishes within `wait`.
    /// Metrics can compute without a core, so this never asks for one.
    pub(crate) fn architecture_core_if_available(
        &self,
        pin: IndexPin,
        wait: Duration,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) -> Option<Arc<ArchitectureCore>> {
        let owner = &self.architecture.0;
        let deadline = Instant::now() + wait;
        let mut state = owner.state.lock().unwrap();
        loop {
            if let Some(Published {
                outcome: Ok(core), ..
            }) = state.answer(pin, CoreRules::Any)
            {
                return Some(core.clone());
            }
            let building = state.running.as_ref().is_some_and(|run| run.pin == pin);
            let remaining = deadline.saturating_duration_since(Instant::now());
            if !building || remaining.is_zero() || state.shutdown {
                return None;
            }
            state = self.wait_for_owner(state, remaining, check).ok()?;
        }
    }

    /// How long a browser read waits for the owner.
    pub(crate) fn architecture_browser_wait(&self) -> Duration {
        #[cfg(feature = "test-support")]
        {
            // Functional tests read a result; a test of `building` sets its own wait.
            *self
                .architecture
                .0
                .browser_wait
                .lock()
                .unwrap()
                .get_or_insert(Duration::from_secs(60))
        }
        #[cfg(not(feature = "test-support"))]
        BROWSER_WAIT
    }

    /// One owner turn: compare head and rules with what is published and build what differs.
    fn architecture_step(self: &Arc<Self>, owner: &ArchitectureOwner, turn: u64) {
        // Before the turn admits its read: a test orders the owner's read against other work.
        owner.hook("architecture_step_started");
        // A live publication's COMMIT waits out every reader's SHARED lock, so the read waits
        // for the publication instead (#1245). It waits on the publication's own signal and
        // holds no lease, lock or snapshot meanwhile; the bound is only a liveness backstop,
        // after which the read's own checks give way again.
        if self.store.publication_writing() {
            owner.hook("architecture_awaiting_publication");
            self.store
                .await_publications_written(PUBLICATION_WAIT_BACKSTOP);
        }
        let Some(lease) = self.background_lease() else {
            owner.state.lock().unwrap().decline(turn, not_taken());
            return;
        };
        // #1313 T10b: sampled before this turn's read is admitted. A catch-up unit that ends
        // after it bumps the count, and this turn then builds rather than skip on a stale read
        // of the queue.
        let settles = owner.state.lock().unwrap().catchup_settles;
        let read = owner.begin_read();
        let admitted = self
            .store
            .evidence_response_daemon_local()
            .and_then(|response| {
                let pin = response.selected_pin(None)?;
                Ok((response, pin))
            });
        let (response, head) = match admitted {
            Ok(admitted) => admitted,
            Err(error) => {
                let mut state = owner.state.lock().unwrap();
                state.look_failed(turn, read, &error);
                drop(state);
                owner.changed.notify_all();
                return;
            }
        };
        // With this turn's read admitted: a test commits a write against it here.
        owner.hook("architecture_step_admitted");
        // #1569: lenient per file, so a nested file that does not load leaves the root file's
        // mappings to the references.
        let rules = response.owner_rules_at(None);
        let live = Live::new(read, head, &rules);
        let config = rules.0;
        // #1569: an older revision is built under its own bundle, its nested apps its own. The
        // request is sampled, its bundle read without the lock, and only that exact request is
        // decided below: one queued meanwhile is its successor, left for the next turn.
        let (sampled, sampled_submission) = {
            let state = owner.state.lock().unwrap();
            (
                state.older.clone().filter(|older| older.pin != head),
                state.older_submission,
            )
        };
        let older_config = sampled
            .as_ref()
            .map(|older| response.owner_rules_at(Some(older.pin)).0);
        owner.hook("architecture_older_sampled");
        let specifiers = live.specifiers.clone();
        let head_key = live.key.clone();
        // #1313 T10b: whether a semantic catch-up of this same head is queued, from this
        // turn's own admitted snapshot: no second snapshot opens while it is held. Its
        // publication is the next head, so an eager build of this one would be superseded.
        let catchup = response.pending_semantic_target_pin().ok().flatten();
        let (key, bases, base_cancelled, defer) = {
            let mut state = owner.state.lock().unwrap();
            let wanted = owner.wanted(&state);
            let Some(turn) = state.choose_head(live, catchup, settles, wanted) else {
                return;
            };
            // The rules decide what an older revision shows, so that request is for this
            // file's bundle at that revision. The head's own pin and a published key need no
            // build; the sampled request is kept only for the bundle read for it; a request
            // queued since the sample is left as it is, for the next turn.
            // The submission, not the key, is what was sampled: an equal key submitted again
            // during the read is a successor too.
            let sampled_hash = older_config
                .as_ref()
                .map(|config| config.as_ref().map(|config| config.content_hash.clone()));
            let same = sampled.is_some() && state.older_submission == sampled_submission;
            match state.older.clone() {
                Some(older)
                    if older.pin == head
                        || state.published.iter().any(|p| p.key == older)
                        || (same && sampled_hash.as_ref() != Some(&older.rules_hash)) =>
                {
                    state.older = None;
                }
                Some(_) if !same => state.ask(),
                _ => {}
            }
            // #1376 part 2: a proposal is built only once the head's own core is.
            state.proposal.retain_current(head, &head_key.rules_hash);
            let older = state
                .older
                .clone()
                .filter(|_| same && (!turn.due || turn.defer));
            let defer = turn.defer;
            let key = if turn.build {
                head_key
            } else if let Some(older) = older {
                // Also while the head waits for its catch-up, whose own owner wakes this one when
                // a unit ends; its publication moves the head and hints the next turn.
                older
            } else {
                let proposal = if turn.due || state.shutdown {
                    None
                } else {
                    state.proposal.take_due(head, &head_key.rules_hash)
                };
                if proposal.is_some() {
                    owner.stop.store(false, Ordering::Release);
                    owner.head_may_have_moved.store(false, Ordering::Release);
                }
                drop(state);
                if defer {
                    owner.hook("architecture_deferred_to_catchup");
                }
                if let Some(request) = proposal {
                    self.architecture_proposal_build(
                        owner,
                        (lease, response),
                        (head, config.as_ref()),
                        request,
                    );
                }
                return;
            };
            if state.shutdown {
                return;
            }
            owner.stop.store(false, Ordering::Release);
            owner.head_may_have_moved.store(false, Ordering::Release);
            let bases = state.bases(&key);
            let base_cancelled = (!bases.is_empty()).then(|| Arc::new(AtomicBool::new(false)));
            state.running = Some(Running {
                pin: key.pin,
                rules_hash: key.rules_hash.clone(),
                progress: None,
                base_cancelled: base_cancelled.clone(),
                specifiers: specifiers.clone(),
            });
            (key, bases, base_cancelled, defer)
        };
        if defer {
            owner.hook("architecture_deferred_to_catchup");
        }
        let pin = key.pin;
        // An older revision's build reads its own bundle, which the request matched.
        let config = if pin == head {
            config
        } else {
            older_config.flatten()
        };
        #[cfg(feature = "test-support")]
        let _work_limit = owner
            .work_limit
            .lock()
            .unwrap()
            .take()
            .map(|limit| limit.apply());
        owner.changed.notify_all();
        owner.hook("architecture_build_started");
        let mut span = crate::telemetry::Span::start("trellis.architecture.build");
        #[cfg(feature = "test-support")]
        owner.builds.fetch_add(1, Ordering::AcqRel);
        let mut check = || {
            if self.store.publication_writing() {
                owner.hook("architecture_read_yielded");
                anyhow::bail!("cancelled: architecture build yielded to a publication");
            }
            anyhow::ensure!(
                !owner.stop.load(Ordering::Acquire),
                "cancelled: architecture build stopped"
            );
            check_base_episode(base_cancelled.as_deref())?;
            if owner.head_may_have_moved.swap(false, Ordering::AcqRel) && self.head_moved(head) {
                owner.hook("architecture_build_superseded");
                anyhow::bail!("cancelled: architecture build superseded");
            }
            // The head check can itself observe a new generation.
            check_base_episode(base_cancelled.as_deref())?;
            Ok(())
        };
        #[cfg(feature = "test-support")]
        let progress_trace = Mutex::new(Vec::new());
        let progress = |progress: ArchitectureProgress| {
            #[cfg(feature = "test-support")]
            progress_trace.lock().unwrap().push(progress);
            if let Some(running) = owner.state.lock().unwrap().running.as_mut() {
                running.progress = Some(progress);
            }
            owner.hook(progress.phase);
        };
        // The read gives its snapshot up at its next check once a live publication raises its
        // write intent (#1245): that publication supersedes this head, or, if it fails, the
        // next turn reads the same head again. Nothing of a yielded read is published.
        let give_way = || {
            if self.store.publication_writing() {
                owner.hook("architecture_read_yielded");
                anyhow::bail!("cancelled: architecture read yielded to a publication");
            }
            Ok(())
        };
        let mut record = BuildRecord::default();
        // Kept out of the record: its fault is the build's and its verification's.
        #[cfg(feature = "test-support")]
        let apps_fault = injected_fault(&owner.fault, "apps").err();
        #[cfg(feature = "test-support")]
        {
            *record.fault.lock().unwrap() = owner.fault.lock().unwrap().take();
            *record.mismatch.lock().unwrap() = owner.mismatch.lock().unwrap().take();
            record.execution_hook = owner.execution_hook.lock().unwrap().take();
        }
        #[cfg(feature = "test-support")]
        let newest_base = bases.first().map(|core| core.pin);
        let built = self.architecture_build(
            (lease, response),
            (pin, config.as_ref(), bases),
            &mut check,
            (&give_way, &|point| owner.hook(point)),
            (&progress, &mut record),
        );
        let built = recheck_build(check().and(built), || self.architecture_current_rules(&key));
        let built =
            self.architecture_verified((pin, config.as_ref()), built, &mut check, &mut record);
        // #1562: the whole checkout's app assignment is part of what the owner publishes. A
        // read that assigns apps (endpoints, describe, an `app` filter) then takes it from
        // the core, and never projects and evaluates the whole checkout inside its own
        // deadline. A failure the revision repeats is kept with the core, as a read got it.
        // Any other failure but a stopped build leaves the core as it was, and a read
        // computes the assignment as before.
        let built = built.and_then(|core| {
            owner.hook("architecture_apps");
            // A core published with a part that failed.
            #[cfg(feature = "test-support")]
            if let Some(error) = &apps_fault {
                core.remember_app_part(
                    config.as_ref(),
                    Err(crate::architecture_core::CoreFailure::of(error)),
                );
            }
            match crate::store::EvidenceResponse::owner_app_assignment_at(
                config.as_ref(),
                &core,
                &mut check,
            ) {
                Err(error) if cancelled(&error) => Err(error),
                _ => Ok(core),
            }
        });
        owner.hook("architecture_build_finished");
        // Hooks can order a publication or retirement here too. Nothing checked before
        // the hook proves this operation is still current afterwards.
        let built = recheck_build(check().and(built), || self.architecture_current_rules(&key));
        owner.hook("architecture_build_judged");
        let mut state = owner.state.lock().unwrap();
        let (built, moved) = state.end_build(&key, built);
        #[cfg(feature = "test-support")]
        let executions: std::collections::BTreeMap<_, _> = record
            .executions
            .iter()
            .map(|(branch, observer)| (*branch, observer.snapshot()))
            .collect();
        #[cfg(feature = "test-support")]
        let execution = executions
            .get(&ArchitectureExecutionBranch::Retry)
            .or_else(|| executions.get(&ArchitectureExecutionBranch::Candidate))
            .cloned()
            .unwrap_or_default();
        #[cfg(feature = "test-support")]
        let references = {
            let mut references = execution.references.clone().unwrap_or_default();
            references.file_references = execution.file_references;
            references
        };
        #[cfg(feature = "test-support")]
        owner.attempts.lock().unwrap().push(ArchitectureAttempt {
            pin,
            base: record.base.or(newest_base),
            path: record.path.clone(),
            semantic_sources: record.semantic_sources.clone(),
            measured_sources: execution.measured_sources,
            native_reads: record.native_reads.clone(),
            references,
            executions,
            progress: progress_trace.into_inner().unwrap(),
            full_retries: record.full_retries,
            compared: record.compared,
            published: built.is_ok()
                || (!moved
                    && built.as_ref().is_err_and(|error| {
                        kept(error)
                            || (!cancelled(error)
                                && !contention(error)
                                && state.retries >= CONTENTION_RETRIES)
                    })),
        });
        match &record.path {
            ArchitectureBuildPath::Full(_) => span.label("trellis.architecture.path", "full"),
            ArchitectureBuildPath::Incremental {
                dirty,
                patched,
                reused,
            } => {
                span.label("trellis.architecture.path", "incremental");
                span.count("trellis.architecture.dirty_documents", dirty.len() as u64);
                span.count(
                    "trellis.architecture.patched_documents",
                    patched.len() as u64,
                );
                span.count("trellis.architecture.reused_documents", reused.len() as u64);
            }
        }
        span.outcome(match &built {
            Ok(_) => "ok",
            Err(error) if cancelled(error) => "cancelled",
            Err(error) if contention(error) => "storage_busy",
            Err(_) => "failed",
        });
        drop(span);
        if state.settle_build(key, specifiers, built.map(Arc::new), moved) {
            owner.published_build(pin, record.path);
        }
        drop(state);
        owner.changed.notify_all();
    }

    /// One build of `pin` (#1301): read A in the admitted `response`, read B in a second
    /// admitted transaction at the same pin, then the computation, which holds no transaction.
    /// Each read's transaction and lease end with it: a retirement waits for reads. Each read
    /// checks `give_way`, then `check`; the computation checks `check`. `hook` marks the
    /// point before read B's admission for tests.
    fn architecture_build(
        &self,
        (lease, response): (super::AdmissionLease, crate::store::EvidenceResponse),
        (pin, config, bases): (
            IndexPin,
            Option<&crate::rules::Config>,
            Vec<Arc<ArchitectureCore>>,
        ),
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
        (give_way, hook): (
            &(impl Fn() -> anyhow::Result<()> + Sync),
            &dyn Fn(&'static str),
        ),
        (progress, record): (&(dyn Fn(ArchitectureProgress) + Sync), &mut BuildRecord),
    ) -> anyhow::Result<ArchitectureCore> {
        #[cfg(feature = "test-support")]
        let _execution = record.execution_scope(ArchitectureExecutionBranch::Candidate);
        let incremental = !bases.is_empty();
        let candidate = (|| {
            let mut read_check = || {
                give_way()?;
                check()
            };
            hook("architecture_read_a");
            let input = response
                .architecture_native_input_kept(
                    pin,
                    Some(&self.architecture.0.kept),
                    &mut read_check,
                    progress,
                )
                .and_then(|input| response.finish(input));
            drop(response);
            drop(lease);
            let input = input?;
            record.native_reads = input.read_documents();
            read_check()?;
            record.fault("prepare")?;
            let mut plan = prepare_architecture_from(
                ArchitectureReadA {
                    input,
                    store: &self.store,
                    config,
                    measure: true,
                    progress,
                    trace: &record.references,
                    #[cfg(feature = "test-support")]
                    work_limit: self.architecture_work_limit(),
                },
                bases,
                &mut read_check,
            )?;
            record.base = plan.base_pin();
            record.path = plan.path.clone();
            record.semantic_sources = plan.semantic_keys();
            read_check()?;
            hook("architecture_read_b");
            let (lease, response) = self.architecture_admission()?;
            hook("architecture_read_b_admitted");
            let read = record.fault("read_b").and_then(|()| {
                response
                    .architecture_plan_read_b(&mut plan, &mut read_check)
                    .and_then(|read| response.finish(read))
            });
            drop(response);
            drop(lease);
            // A stop outranks even an integrity or contention error carried by B.
            read_check()?;
            let read = read?;
            record.fault("finish")?;
            finish_architecture(plan, read, &mut read_check)
        })();
        give_way()?;
        check()?;
        match candidate {
            Err(error)
                if incremental
                    && !cancelled(&error)
                    && !contention(&error)
                    && (matches!(record.path, ArchitectureBuildPath::Incremental { .. })
                        || record.path == ArchitectureBuildPath::Full(FullReason::NoBase)) =>
            {
                record.path = ArchitectureBuildPath::Full(
                    if error.downcast_ref::<ReferenceWorkMargin>().is_some() {
                        FullReason::ReferenceWorkMargin
                    } else {
                        FullReason::IncrementalFailure
                    },
                );
                hook("architecture_full_retry");
                give_way()?;
                check()?;
                self.architecture_current_rules(&CoreKey {
                    pin,
                    rules_hash: config.map(|config| config.content_hash.clone()),
                })?;
                check()?;
                *record.references.lock().unwrap() = Default::default();
                record.full_retries += 1;
                #[cfg(feature = "test-support")]
                let _execution = record.execution_scope(ArchitectureExecutionBranch::Retry);
                self.architecture_full(pin, config, check, progress, record)
            }
            result => result,
        }
    }

    fn architecture_current_rules(&self, key: &CoreKey) -> anyhow::Result<()> {
        use anyhow::Context;
        self.architecture.0.hook("architecture_before_recheck");
        let head = self.architecture.0.state.lock().unwrap().head;
        let lease = self
            .background_lease()
            .context("cancelled: architecture read retired")?;
        let read = self.architecture.0.begin_read();
        let selected = self
            .store
            .evidence_response_daemon_local()
            .and_then(|response| {
                let selected = response.selected_pin(None)?;
                let current = Live::new(read, selected, &response.owner_rules_at(None));
                // #1569: an older revision's bundle decides its nested apps from it.
                let built = if key.pin == selected {
                    current.key.rules_hash.clone()
                } else {
                    response
                        .owner_rules_at(Some(key.pin))
                        .0
                        .map(|config| config.content_hash)
                };
                Ok((selected, current, built))
            });
        drop(lease);
        let (selected, current, built) = selected.map_err(|error| {
            if contention(&error) {
                error
            } else {
                error.context("cancelled: architecture head not admitted")
            }
        })?;
        self.architecture.0.hook("architecture_rules_read");
        {
            let mut state = self.architecture.0.state.lock().unwrap();
            // An observation ends the episode even when this operation cannot publish.
            // In particular, a later return to A must not resurrect its pre-B base.
            // A later read that found something else stays, and does not confirm the build.
            anyhow::ensure!(
                state.observe(current),
                "cancelled: architecture rules read again meanwhile"
            );
        }
        anyhow::ensure!(
            head == Some(selected),
            "cancelled: architecture head superseded"
        );
        anyhow::ensure!(
            built == key.rules_hash,
            "cancelled: architecture rules superseded"
        );
        Ok(())
    }

    /// Independent original full computation: fresh A and all-source B at the same pin.
    fn architecture_full(
        &self,
        pin: IndexPin,
        config: Option<&crate::rules::Config>,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
        progress: &(dyn Fn(ArchitectureProgress) + Sync),
        record: &mut BuildRecord,
    ) -> anyhow::Result<ArchitectureCore> {
        #[cfg(feature = "test-support")]
        let _work_limit = self.architecture_work_limit().apply();
        check()?;
        let (lease, response) = self.architecture_admission()?;
        let input = response
            .architecture_native_input(pin, check, progress)
            .and_then(|input| response.finish(input));
        drop(response);
        drop(lease);
        let mut input = input?;
        record.semantic_sources = input.document_keys();
        progress(ArchitectureProgress {
            phase: "resolving",
            completed: 0,
            total: record.semantic_sources.len(),
        });
        check()?;
        let (lease, response) = self.architecture_admission()?;
        let read = response
            .architecture_semantic_input(&mut input, check)
            .and_then(|()| response.finish(()));
        drop(response);
        drop(lease);
        check()?;
        read?;
        self.architecture.0.hook("architecture_full_compute");
        record.fault("full_compute")?;
        check()?;
        let limit = input.reference_limit(check)?;
        let core = ArchitectureCore::compute(&self.store, input, config, true, check, progress)?;
        record.semantic_sources = core.document_keys().to_vec();
        *record.references.lock().unwrap() = core.full_reference_trace(limit);
        Ok(core)
    }

    #[cfg(feature = "test-support")]
    fn architecture_work_limit(&self) -> crate::references::ReferenceWorkLimitForTests {
        crate::references::ReferenceWorkLimitForTests::capture()
    }

    /// A lease and an admitted read for a build's later read. Without a lease the runtime is
    /// retiring, and a read that cannot be admitted is retried as a turn's first read is: by
    /// contention, or else by the next hint. Either stops this build as cancelled.
    fn architecture_admission(
        &self,
    ) -> anyhow::Result<(super::AdmissionLease, crate::store::EvidenceResponse)> {
        use anyhow::Context;
        let lease = self
            .background_lease()
            .context("cancelled: architecture read retired")?;
        let admitted = self.store.evidence_response_daemon_local();
        // A test makes the next admission fail with an integrity fault, as a corrupt read would.
        #[cfg(feature = "test-support")]
        let admitted = match self.architecture.0.admission_fault.lock().unwrap().take() {
            Some(fault) => Err(crate::store::SelectedIntegrity(fault).into()),
            None => admitted,
        };
        let response = admitted.map_err(|error| {
            if contention(&error) {
                error
            } else {
                error.context("cancelled: architecture read not admitted")
            }
        })?;
        Ok((lease, response))
    }

    /// Compare with independently admitted full inputs. Equality retains the candidate's
    /// shared parts; a mismatch serves the full result without a second publication.
    fn architecture_verified(
        &self,
        (pin, config): (IndexPin, Option<&crate::rules::Config>),
        built: anyhow::Result<ArchitectureCore>,
        check: &mut (impl FnMut() -> anyhow::Result<()> + Send),
        record: &mut BuildRecord,
    ) -> anyhow::Result<ArchitectureCore> {
        check()?;
        let owner = &self.architecture.0;
        if !owner.verifying() || built.as_ref().is_err_and(|error| !kept(error)) {
            return built;
        }
        owner.hook("architecture_verify_started");
        check()?;
        let mut oracle = BuildRecord::default();
        #[cfg(feature = "test-support")]
        let _execution = record.execution_scope(ArchitectureExecutionBranch::Oracle);
        #[cfg(feature = "test-support")]
        {
            *oracle.fault.lock().unwrap() = record.fault.lock().unwrap().take();
        }
        let full = oracle
            .fault("oracle")
            .and_then(|()| self.architecture_full(pin, config, check, &|_| {}, &mut oracle));
        check()?;
        if full.as_ref().is_err_and(|error| !kept(error)) {
            return full;
        }
        self.architecture_current_rules(&CoreKey {
            pin,
            rules_hash: config.map(|config| config.content_hash.clone()),
        })?;
        check()?;
        let difference = match (&built, &full) {
            (Ok(candidate), Ok(oracle)) => {
                let candidate = candidate.canonical()?;
                #[cfg(feature = "test-support")]
                let candidate = {
                    let mut candidate = candidate;
                    if let Some(pointer) = record.mismatch.lock().unwrap().take() {
                        *candidate
                            .pointer_mut(&pointer)
                            .ok_or_else(|| anyhow::anyhow!("invalid mismatch injection path"))? =
                            serde_json::json!("injected mismatch");
                    }
                    candidate
                };
                crate::architecture_core::first_difference(&candidate, &oracle.canonical()?)
            }
            (Err(candidate), Err(oracle)) => {
                (format!("{candidate:#}") != format!("{oracle:#}")).then(|| "/failure".into())
            }
            _ => Some("/outcome".into()),
        };
        check()?;
        self.architecture_current_rules(&CoreKey {
            pin,
            rules_hash: config.map(|config| config.content_hash.clone()),
        })?;
        check()?;
        #[cfg(feature = "test-support")]
        owner.verified.fetch_add(1, Ordering::AcqRel);
        record.compared = true;
        if let Some(at) = difference {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr().lock(),
                "architecture verify: pin={pin:?} attempted={:?} first_difference={at}",
                record.path
            );
            #[cfg(feature = "test-support")]
            owner.differences.lock().unwrap().push(at);
            full
        } else {
            built
        }
    }

    /// Whether a head newer than `pin` is published. Retirement answers no.
    fn head_moved(&self, pin: IndexPin) -> bool {
        self.background_lease().is_some_and(|_lease| {
            let read = self.architecture.0.begin_read();
            self.store
                .evidence_response_daemon_local()
                .and_then(|fresh| Ok((fresh.selected_pin(None)?, fresh)))
                .is_ok_and(|(head, fresh)| {
                    if head.index_generation != pin.index_generation {
                        let live = Live::new(read, head, &fresh.owner_rules_at(None));
                        self.architecture.0.state.lock().unwrap().observe(live);
                    }
                    head != pin
                })
        })
    }

    #[cfg(feature = "test-support")]
    pub fn set_architecture_hook_for_tests(&self, hook: TestHook) {
        *self.architecture.0.test_hook.lock().unwrap() = Some(hook);
    }

    /// Install one operation's scoped execution hook; retries and its oracle share
    /// the callback but record their observations independently.
    #[cfg(feature = "test-support")]
    pub fn set_architecture_execution_hook_for_tests(&self, hook: ArchitectureExecutionHook) {
        *self.architecture.0.execution_hook.lock().unwrap() = Some(hook);
    }

    #[cfg(feature = "test-support")]
    pub fn architecture_core_for_tests(
        &self,
        pin: IndexPin,
    ) -> Option<crate::architecture_core::ArchitectureCoreHandle> {
        self.architecture
            .0
            .state
            .lock()
            .unwrap()
            .published
            .iter()
            .find(|published| published.key.pin == pin)
            .and_then(|published| published.outcome.as_ref().ok())
            .map(|core| ArchitectureCore::test_handle(core.clone()))
    }

    #[cfg(feature = "test-support")]
    pub fn architecture_attempts_for_tests(&self) -> Vec<ArchitectureAttempt> {
        self.architecture.0.attempts.lock().unwrap().clone()
    }

    #[cfg(feature = "test-support")]
    pub fn architecture_differences_for_tests(&self) -> Vec<String> {
        self.architecture.0.differences.lock().unwrap().clone()
    }

    /// Inject one operation-local ordinary, stopped, or contended stage failure.
    #[cfg(feature = "test-support")]
    pub fn set_architecture_fault_for_tests(&self, stage: &'static str, error: String) {
        *self.architecture.0.fault.lock().unwrap() = Some((stage, error));
    }

    #[cfg(feature = "test-support")]
    pub fn set_architecture_admission_fault_for_tests(&self, error: String) {
        *self.architecture.0.admission_fault.lock().unwrap() = Some(error);
    }

    #[cfg(feature = "test-support")]
    pub fn set_architecture_mismatch_for_tests(&self, pointer: String) {
        *self.architecture.0.mismatch.lock().unwrap() = Some(pointer);
    }

    /// Capture the requesting thread's work and site RAII overrides before the owner starts.
    #[cfg(feature = "test-support")]
    pub fn capture_architecture_work_limit_for_tests(&self) {
        *self.architecture.0.work_limit.lock().unwrap() =
            Some(crate::references::ReferenceWorkLimitForTests::capture());
    }

    /// Admission leases held now.
    #[cfg(feature = "test-support")]
    pub fn leases_for_tests(&self) -> usize {
        self.leases()
    }

    /// Whether the owner has a core published for `pin` built with a rules file.
    #[cfg(feature = "test-support")]
    pub fn architecture_ruled_core_published_for_tests(&self, pin: IndexPin) -> bool {
        let state = self.architecture.0.state.lock().unwrap();
        state
            .published
            .iter()
            .any(|p| p.key.pin == pin && p.key.rules_hash.is_some())
    }

    /// Builds this runtime has started.
    #[cfg(feature = "test-support")]
    pub fn architecture_builds_for_tests(&self) -> usize {
        self.architecture.0.builds.load(Ordering::Acquire)
    }

    /// An Explore read's lookup of `pin`, admitted now.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn architecture_look_up(
        self: &Arc<Self>,
        pin: IndexPin,
        rules: CoreRules<'_>,
    ) -> anyhow::Result<Arc<ArchitectureCore>> {
        self.architecture_published(
            pin,
            (rules, None),
            self.architecture_reads(),
            false,
            &mut || Ok(()),
        )
    }

    /// Ask for `building` without a wait, as the overview does.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn architecture_note(self: &Arc<Self>, building: &ArchitectureBuilding) {
        let mut state = self.architecture.0.state.lock().unwrap();
        let asked = state.reads;
        self.request_missing(&mut state, building, asked);
    }

    /// Whether the owner still owes work for the published head `pin`, for the tests' settled
    /// wait: a turn is running or due, `pin` was not read yet, or its core is owed
    /// (`OwnerState::owed`). A head that semantic catch-up or maintenance published is read by
    /// the worker's next step, so until then the owner owes its build (#798).
    pub(crate) fn architecture_owes(&self, pin: IndexPin) -> bool {
        let owner = &self.architecture.0;
        let state = owner.state.lock().unwrap();
        state.hinted
            || state.stepping
            || state.retry_at.is_some()
            || state.live.as_ref().is_none_or(|live| live.key.pin != pin)
            || (owner.wanted(&state) && state.owed())
    }

    /// Wait until the owner has no turn running or due.
    #[cfg(any(test, feature = "test-support"))]
    pub fn await_architecture_idle_for_tests(&self) {
        let owner = &self.architecture.0;
        let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
        let mut state = owner.state.lock().unwrap();
        while state.hinted || state.stepping || state.retry_at.is_some() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "the architecture owner did not settle"
            );
            state = owner.changed.wait_timeout(state, remaining).unwrap().0;
        }
    }

    /// Keep the owner's Read A documents packed between builds (#1430).
    pub fn compress_kept_architecture_documents(&self) {
        self.architecture
            .0
            .kept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .packed = true;
    }

    /// Queue a page's request for an older revision under the rules `rules_hash`, as a read
    /// queues one (#1569 review).
    #[cfg(feature = "test-support")]
    pub fn architecture_request_older_for_tests(
        self: &Arc<Self>,
        pin: IndexPin,
        rules_hash: Option<&str>,
    ) {
        self.architecture_request_older(pin, CoreRules::Exactly(rules_hash));
        self.architecture_hint();
    }

    #[cfg(feature = "test-support")]
    pub fn set_architecture_on_demand_for_tests(&self) {
        self.architecture.0.on_demand.store(true, Ordering::Release);
    }

    /// Turn verify mode (#1301) on or off for this runtime's owner. It is on by default.
    #[cfg(feature = "test-support")]
    pub fn set_architecture_verify_incremental_for_tests(&self, on: bool) {
        self.architecture.0.verify.store(on, Ordering::Release);
    }

    /// Builds verify mode compared with a full build of the same revision.
    #[cfg(feature = "test-support")]
    pub fn architecture_verified_for_tests(&self) -> usize {
        self.architecture.0.verified.load(Ordering::Acquire)
    }

    /// The path of each build that published a core or a kept failure, oldest first.
    #[cfg(feature = "test-support")]
    pub fn architecture_build_paths_for_tests(
        &self,
    ) -> Vec<(IndexPin, crate::architecture_core::ArchitectureBuildPath)> {
        self.architecture.0.paths.lock().unwrap().clone()
    }

    #[cfg(feature = "test-support")]
    pub fn set_architecture_browser_wait_for_tests(&self, wait: Duration) {
        *self.architecture.0.browser_wait.lock().unwrap() = Some(wait);
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use crate::http::RetireOutcome;
    use std::sync::mpsc;

    fn reconcile_without_architecture(state: &Arc<DaemonState>) {
        state.set_architecture_on_demand_for_tests();
        state.worker_step().unwrap();
        state.await_architecture_idle_for_tests();
    }

    #[test]
    fn explore_context_core_lookup_never_requests_work() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        reconcile_without_architecture(&state);
        let pin = head(&state);
        let before = {
            let owner = state.architecture.0.state.lock().unwrap();
            (
                owner.asked.clone(),
                owner.hinted,
                owner.deferred,
                owner.demanded,
            )
        };
        let builds = state.architecture_builds_for_tests();
        let error = state
            .architecture_look_up(pin, CoreRules::Exactly(None))
            .err()
            .expect("unpublished core must retry");
        let building = error.downcast_ref::<ArchitectureBuilding>().unwrap();
        assert_eq!(building.pin, pin);
        assert_eq!(building.rules, WantedRules::Exactly(None));
        let owner = state.architecture.0.state.lock().unwrap();
        assert_eq!(
            (
                owner.asked.clone(),
                owner.hinted,
                owner.deferred,
                owner.demanded
            ),
            before
        );
        assert_eq!(state.architecture_builds_for_tests(), builds);
    }

    #[test]
    fn explore_context_core_lookup_preserves_exact_published_failure() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        reconcile_without_architecture(&state);
        let pin = head(&state);
        let failure = crate::store::SelectedIntegrity("captured corrupt reference".into());
        state
            .architecture
            .0
            .state
            .lock()
            .unwrap()
            .published
            .push(Published {
                key: CoreKey {
                    pin,
                    rules_hash: Some("captured".into()),
                },
                outcome: Err(CoreFailure::of(&failure.into())),
                report_once: false,
                specifiers: Vec::new(),
            });
        let error = state
            .architecture_look_up(pin, CoreRules::Exactly(Some("captured")))
            .err()
            .expect("published failure must not become building");
        assert!(
            error
                .downcast_ref::<crate::store::SelectedIntegrity>()
                .is_some(),
            "{error:#}"
        );
        let other = state
            .architecture_look_up(pin, CoreRules::Exactly(None))
            .err()
            .expect("another rules file cannot answer");
        assert!(other.downcast_ref::<ArchitectureBuilding>().is_some());
        assert_eq!(state.architecture_builds_for_tests(), 0);
        let cancelled = state
            .architecture_published(
                pin,
                (CoreRules::Exactly(Some("captured")), None),
                0,
                false,
                &mut || anyhow::bail!("cancelled"),
            )
            .err()
            .unwrap();
        assert_eq!(cancelled.to_string(), "cancelled");
    }

    #[test]
    fn explore_context_core_lookup_reuses_owner_publication() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        state.worker_step().unwrap();
        state.await_architecture_idle_for_tests();
        let pin = head(&state);
        let first = state
            .architecture_look_up(pin, CoreRules::Exactly(None))
            .unwrap();
        let builds = state.architecture_builds_for_tests();
        let second = state
            .architecture_look_up(pin, CoreRules::Exactly(None))
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        let other = state
            .architecture_look_up(pin, CoreRules::Exactly(Some("another-config")))
            .err()
            .expect("no captured-config fallback");
        assert!(other.downcast_ref::<ArchitectureBuilding>().is_some());
        assert_eq!(state.architecture_builds_for_tests(), builds);
    }

    /// #2182: Explore's wait asks for a core that no build is making, and ends with it. A core
    /// that is published is not asked for again.
    #[test]
    fn explore_context_core_wait_asks_for_a_missing_core_once() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        reconcile_without_architecture(&state);
        let pin = head(&state);
        let building = ArchitectureBuilding {
            pin,
            progress: None,
            rules: WantedRules::Exactly(None),
            proposal: None,
            since: Some(0),
            mappings: None,
        };
        let bound = crate::testing::HANG_BACKSTOP;
        let waited = state.architecture_explore_wait(&building, bound, &mut || Ok(()));
        assert!(waited.unwrap().is_none());
        let core = state
            .architecture_look_up(pin, CoreRules::Exactly(None))
            .unwrap();
        assert_eq!(core.pin, pin);
        state.architecture_note(&building);
        state.await_architecture_idle_for_tests();
        assert_eq!(state.architecture_builds_for_tests(), 1);
    }

    /// #2182: a wait for rules the owner finds replaced ends, so the caller reads the new ones.
    #[test]
    fn explore_context_core_wait_ends_when_its_rules_are_replaced() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        reconcile_without_architecture(&state);
        let building = ArchitectureBuilding {
            pin: head(&state),
            progress: None,
            rules: WantedRules::Exactly(Some("replaced".into())),
            proposal: None,
            since: Some(0),
            mappings: None,
        };
        let bound = crate::testing::HANG_BACKSTOP;
        let waited = state.architecture_explore_wait(&building, bound, &mut || Ok(()));
        assert!(waited.unwrap().is_none());
    }

    /// #2182: while a temporary failure is published, asking leaves it, the time of its next
    /// attempt and the owner's retry budget as they are.
    #[test]
    fn explore_context_core_request_keeps_the_owners_retries() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        reconcile_without_architecture(&state);
        let pin = head(&state);
        let building = ArchitectureBuilding {
            pin,
            progress: None,
            rules: WantedRules::Exactly(None),
            proposal: None,
            since: Some(0),
            mappings: None,
        };
        let key = CoreKey {
            pin,
            rules_hash: None,
        };
        let due = {
            let mut owner = state.architecture.0.state.lock().unwrap();
            owner.retries = CONTENTION_RETRIES;
            owner.publish_passing(
                key,
                CoreFailure::of(&anyhow::anyhow!("storage_busy: test")),
                Vec::new(),
            );
            owner.later.as_ref().unwrap().due
        };
        for _ in 0..3 {
            state.architecture_note(&building);
            let error = state
                .architecture_look_up(pin, CoreRules::Exactly(None))
                .err()
                .expect("the failure stays published");
            assert!(error.is::<BuildMayPass>(), "{error:#}");
        }
        let owner = state.architecture.0.state.lock().unwrap();
        assert!(!owner.hinted);
        assert_eq!(owner.retries, CONTENTION_RETRIES);
        assert_eq!(owner.later.as_ref().unwrap().due, due);
        drop(owner);
        assert_eq!(state.architecture_builds_for_tests(), 0);
    }

    #[test]
    fn architecture_verify_candidate_policy_exact_environment_value() {
        use std::ffi::OsStr;
        assert!(verify_value(Some(OsStr::new("1"))));
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("true"),
            Some("01"),
            Some("1 "),
        ] {
            assert!(!verify_value(value.map(OsStr::new)), "{value:?}");
        }
    }

    /// Holds the owner's build at the `nth` time it reaches `point` until the sender drops.
    fn hold_at(
        state: &Arc<DaemonState>,
        point: &'static str,
        nth: usize,
    ) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered, reached) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let seen = std::sync::atomic::AtomicUsize::new(0);
        state.set_architecture_hook_for_tests(Arc::new(move |at| {
            if at == point && seen.fetch_add(1, Ordering::AcqRel) == nth {
                let _ = entered.send(());
                let _ = held
                    .lock()
                    .unwrap()
                    .recv_timeout(crate::testing::HANG_BACKSTOP);
            }
        }));
        (reached, release)
    }

    fn head(state: &DaemonState) -> IndexPin {
        state
            .store
            .evidence_response_daemon_local()
            .and_then(|response| response.selected_pin(None))
            .unwrap()
    }

    /// Only a build's read holds a lease: retirement goes ahead while it computes, and the
    /// owner's next turn never cancels a requested retirement.
    #[test]
    fn retirement_does_not_wait_for_a_build_to_compute() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        let (reached, release) = hold_at(&state, "resolving", 0);
        // The publication's own hint starts the build (#798).
        state.worker_step().unwrap();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        assert_eq!(state.leases(), 0);
        assert!(matches!(
            state.request_retire(|_| true),
            RetireOutcome::Requested
        ));
        assert!(state.background_lease().is_none());
        state.architecture_hint();
        assert!(matches!(
            state.request_retire(|_| true),
            RetireOutcome::Requested
        ));
        drop(release);
        assert_eq!(state.architecture_builds_for_tests(), 1);
    }

    /// #798: a retirement asked for while the head's eager build is reading it declines, as for
    /// any admitted read, and is requested once that read has ended. Retirement is retried, so
    /// the warm read delays it and never starves it.
    #[test]
    fn a_retirement_during_the_build_read_declines_then_is_requested() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        let (reached, release) = hold_at(&state, "reading", 0);
        state.worker_step().unwrap();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        assert_eq!(state.leases(), 1);
        assert!(matches!(
            state.request_retire(|_| true),
            RetireOutcome::Declined
        ));
        drop(release);
        state.await_architecture_idle_for_tests();
        assert_eq!(state.leases(), 0);
        assert!(matches!(
            state.request_retire(|_| true),
            RetireOutcome::Requested
        ));
    }

    /// #798: a publication builds the new head with no rules file and no read asking, so the
    /// first read finds its core published.
    #[test]
    fn a_publication_builds_the_head_without_rules_or_a_read() {
        let (_tmp, _store, state, _roots, identity) =
            crate::http::exceptional_recovery_tests::fixture();
        assert!(!identity.root.join(crate::rules::RULES_PATH).exists());
        let (reached, release) = hold_at(&state, "architecture_build_finished", 0);
        state.worker_step().unwrap();
        reached
            .recv_timeout(crate::testing::HANG_BACKSTOP)
            .expect("the publication started a build");
        drop(release);
        // Waits only while that build publishes; this never asks for a build.
        let core = state.architecture_core_if_available(
            head(&state),
            crate::testing::HANG_BACKSTOP,
            &mut || Ok(()),
        );
        assert!(core.is_some());
        assert!(
            state
                .architecture_core(head(&state), CoreRules::Any, Duration::ZERO, &mut || Ok(()))
                .is_ok()
        );
        assert_eq!(state.architecture_builds_for_tests(), 1);
    }

    /// #1865: rules files changed under one head, with the worker and the owner's turns driven
    /// by hand.
    struct RulesEdits {
        _tmp: tempfile::TempDir,
        state: Arc<DaemonState>,
        root: std::path::PathBuf,
    }
    impl RulesEdits {
        /// A settled first head, without a rules file. `nested` is an app of its own.
        fn new() -> Self {
            let (tmp, store, state, _roots, identity) =
                crate::http::exceptional_recovery_tests::fixture();
            let root = identity.root.clone();
            for (path, text) in [
                (
                    "Cargo.toml",
                    "[package]\nname = \"top\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
                ),
                ("src/lib.rs", "pub fn top() {}\n"),
                (
                    "nested/Cargo.toml",
                    "[package]\nname = \"nested\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
                ),
                ("nested/src/lib.rs", "pub fn nested() {}\n"),
            ] {
                let path = root.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            store
                .enqueue_request(&crate::indexer::IndexOptions::new(root.clone()), None)
                .unwrap();
            // A step takes one queued request, and each may publish a head. With the queue
            // empty, the steps of a test compare rules at one head.
            while store.earliest_unfinished_request().unwrap().is_some() {
                state.worker_step().unwrap();
            }
            state.await_architecture_idle_for_tests();
            let edits = Self {
                _tmp: tmp,
                state,
                root,
            };
            edits.answered(edits.builds());
            edits
        }

        fn builds(&self) -> usize {
            self.state.architecture_builds_for_tests()
        }

        /// Write the rules file of `app` with one layer or, for `None`, one that does not load.
        fn write(&self, app: &str, layer: Option<&str>) {
            let path = self.root.join(app).join(crate::rules::RULES_PATH);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text = match layer {
                Some(layer) => {
                    format!("version=1\n[layers.{layer}]\norder=1\npaths=['src/**']\n")
                }
                None => "version=1\n[layers.\n".to_owned(),
            };
            std::fs::write(path, text).unwrap();
        }

        fn remove(&self, app: &str) {
            std::fs::remove_file(self.root.join(app).join(crate::rules::RULES_PATH)).unwrap();
        }

        fn step(&self) {
            self.state.worker_step().unwrap();
        }

        /// An owner turn that no step's comparison led to.
        fn turn(&self) {
            self.state.architecture_hint();
            self.state.await_architecture_idle_for_tests();
        }

        /// The published core is of exactly the rules on disk, after `builds` builds in all.
        fn answered(&self, builds: usize) {
            self.state.await_architecture_idle_for_tests();
            assert_eq!(self.builds(), builds);
            let rules = self
                .state
                .store
                .evidence_response_daemon_local()
                .unwrap()
                .owner_rules_at(None);
            assert!(!rules.1, "the rules files load");
            let hash = rules.0.map(|config| config.content_hash);
            let pin = head(&self.state);
            self.state
                .architecture_look_up(pin, CoreRules::Exactly(hash.as_deref()))
                .expect("a core of the current rules");
            assert!(!self.state.architecture_owes(pin));
        }

        /// Fail the next build with `error`, its retries already used up.
        fn fail_next_build(&self, error: &str) {
            let state = Arc::downgrade(&self.state);
            self.state
                .set_architecture_hook_for_tests(Arc::new(move |at| {
                    if at == "architecture_build_started"
                        && let Some(state) = state.upgrade()
                    {
                        state.architecture.0.state.lock().unwrap().retries = CONTENTION_RETRIES;
                    }
                }));
            self.state
                .set_architecture_fault_for_tests("every", error.into());
        }

        /// What Explore reads: the published outcome of the rules on disk.
        fn explored(&self) -> anyhow::Result<Arc<ArchitectureCore>> {
            let response = self.state.store.evidence_response_daemon_local()?;
            let rules = response.owner_rules_at(None).0;
            let hash = rules.map(|config| config.content_hash);
            self.state.architecture_look_up(
                response.selected_pin(None)?,
                CoreRules::Exactly(hash.as_deref()),
            )
        }

        /// Pass the wait for the next later attempt, and return how many builds have failed.
        fn make_later_due(&self) -> u32 {
            let mut state = self.state.architecture.0.state.lock().unwrap();
            let later = state.later.as_mut().expect("a later attempt");
            assert!(later.due > Instant::now());
            later.due = Instant::now();
            later.failures
        }

        /// Wait for the owner to settle, making each quick retry due at once.
        fn settle_retrying_at_once(&self) {
            let owner = &self.state.architecture.0;
            let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
            let mut state = owner.state.lock().unwrap();
            while state.pending() {
                if state.retry_at.is_some() {
                    state.retry_at = Some(Instant::now());
                    owner.changed.notify_all();
                }
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "the owner did not settle");
                state = owner.changed.wait_timeout(state, left).unwrap().0;
            }
        }

        /// Read the head and rules as a step does, without giving the owner a turn.
        fn observe_only(&self) {
            let response = self.state.store.evidence_response_daemon_local().unwrap();
            let rules = response.owner_rules_at(None);
            let read = self.state.architecture.0.begin_read();
            let live = Live::new(read, response.selected_pin(None).unwrap(), &rules);
            self.state
                .architecture
                .0
                .state
                .lock()
                .unwrap()
                .observe(live);
        }

        /// Rules A, whose build failed in a way that may pass. The next build succeeds.
        fn failed_a(&self) {
            self.write("", Some("a"));
            self.fail_next_build("an ordinary fault");
            self.step();
            self.state.await_architecture_idle_for_tests();
            assert!(self.explored().is_err());
            self.stop_failing();
        }

        fn stop_failing(&self) {
            self.state.set_architecture_hook_for_tests(Arc::new(|_| {}));
        }
    }

    /// Rules A are built; the file changes to B, `turn` gives the owner a turn that builds B
    /// without a step comparing it, and the file goes back to A. The next step must have A
    /// built again: B's core replaced it.
    fn rules_return_after(turn: impl Fn(&RulesEdits)) {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("before"));
        edits.step();
        edits.answered(builds + 1);
        edits.write("", Some("after"));
        turn(&edits);
        edits.answered(builds + 2);
        edits.write("", Some("before"));
        edits.step();
        edits.answered(builds + 3);
        // With nothing changed since, a step gives no turn.
        edits.step();
        edits.answered(builds + 3);
    }

    /// A hook that holds the owner at the first `hold` until the sender is dropped.
    fn owner_held(
        edits: &RulesEdits,
        hold: &'static str,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (reach, reached) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(Some((reach, held)));
        let hook = move |point: &'static str| {
            if point == hold
                && let Some((reach, held)) = held.lock().unwrap().take()
            {
                let _ = reach.send(());
                let _ = held.recv_timeout(crate::testing::HANG_BACKSTOP);
            }
        };
        edits.state.set_architecture_hook_for_tests(Arc::new(hook));
        (reached, release)
    }

    impl RulesEdits {
        /// What an Explore read of the rules on disk finds missing.
        fn missing(&self) -> ArchitectureBuilding {
            let error = self.explored().err().expect("no core yet");
            error.downcast().unwrap_or_else(|error| panic!("{error:#}"))
        }

        /// Its wait, without a bound of its own: `None` to read again, or the owner's failure.
        fn wait(&self, missing: &ArchitectureBuilding) -> Option<anyhow::Error> {
            let bound = crate::testing::HANG_BACKSTOP;
            let waited = self
                .state
                .architecture_explore_wait(missing, bound, &mut || Ok(()));
            waited
                .map(|still| assert!(still.is_none(), "the owner never answered"))
                .err()
        }

        /// The wait ends with a failure that will be tried again.
        fn wait_fails(&self, missing: &ArchitectureBuilding) {
            let error = self.wait(missing).expect("a failure");
            assert!(error.is::<BuildMayPass>(), "{error:#}");
        }

        fn owner(&self) -> std::sync::MutexGuard<'_, OwnerState> {
            self.state.architecture.0.state.lock().unwrap()
        }

        /// Explore answers a failure that will be tried again, and asking starts nothing.
        fn given_up(&self, missing: &ArchitectureBuilding) {
            let error = self.explored().err().expect("no core");
            assert!(error.is::<BuildMayPass>(), "{error:#}");
            self.state.architecture_note(missing);
            assert!(!self.owner().pending());
        }
    }

    /// #2182: the owner read other rules between an Explore read's lookup and its wait, and
    /// builds for them. The wait ends at once, although no other observation comes.
    #[test]
    fn explore_wait_ends_when_the_owner_already_builds_other_rules() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("before"));
        let missing = edits.missing();
        edits.write("", Some("after"));
        let (reached, release) = owner_held(&edits, "architecture_build_started");
        edits.state.architecture_hint();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        assert!(edits.wait(&missing).is_none());
        assert!(edits.owner().building_live(), "the other build is held");
        drop(release);
        edits.answered(builds + 1);
    }

    /// #2182: rules the owner has not read yet are not taken for replaced ones: the request
    /// makes it read and build them.
    #[test]
    fn explore_wait_builds_rules_the_owner_has_not_read_yet() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("unread"));
        let missing = edits.missing();
        assert!(edits.wait(&missing).is_none());
        edits.explored().unwrap();
        edits.answered(builds + 1);
    }

    /// #2182: a second request during the first one's turn, and one after it failed on
    /// contention, leave the retry its time.
    #[test]
    fn repeated_requests_do_not_bring_a_contention_retry_forward() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("busy"));
        let missing = edits.missing();
        let (reached, release) = owner_held(&edits, "architecture_step_started");
        edits
            .state
            .set_architecture_fault_for_tests("every", "storage_busy: test".into());
        edits.state.architecture_note(&missing);
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        edits.state.architecture_note(&missing);
        drop(release);
        let owner = &edits.state.architecture.0;
        let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
        let mut state = owner.state.lock().unwrap();
        while state.stepping || state.retries == 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "the build did not fail");
            state = owner.changed.wait_timeout(state, left).unwrap().0;
        }
        let due = state.retry_at.expect("the retry keeps its bound");
        assert!(!state.hinted);
        drop(state);
        edits.state.architecture_note(&missing);
        assert_eq!(edits.owner().retry_at, Some(due));
        assert_eq!(edits.owner().retries, 1);
        edits.answered(builds + 2);
    }

    /// #2182: contention used up the attempts. The wait ends at once with a failure, and asking
    /// again starts no attempt; the next worker step does.
    #[test]
    fn explore_fails_once_contention_used_up_the_attempts() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("busy"));
        let missing = edits.missing();
        edits.fail_next_build("storage_busy: test");
        edits.wait_fails(&missing);
        edits.state.await_architecture_idle_for_tests();
        edits.given_up(&missing);
        edits.wait_fails(&missing);
        assert_eq!(edits.builds(), builds + 1);
        edits.stop_failing();
        edits.step();
        edits.answered(builds + 2);
    }

    /// #2182: while the last attempt at rules A runs, the file changes to B, a question asks for
    /// B, and the file goes back to A. That brings A no attempt beyond the used-up ones.
    #[test]
    fn a_request_for_other_rules_does_not_restart_a_spent_series() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("busy"));
        let busy = edits.missing();
        let (reached, release) = hold_at(&edits.state, "architecture_build_started", 0);
        edits
            .state
            .set_architecture_fault_for_tests("every", "storage_busy: test".into());
        edits.state.architecture_note(&busy);
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        edits.write("", Some("brief"));
        let brief = edits.missing();
        edits.state.architecture_note(&brief);
        edits.write("", Some("busy"));
        edits.owner().retries = CONTENTION_RETRIES;
        drop(release);
        edits.state.await_architecture_idle_for_tests();
        assert_eq!(edits.builds(), builds + 1);
        edits.given_up(&busy);
        assert!(edits.wait(&brief).is_none(), "others now");
        edits.stop_failing();
        edits.step();
        edits.answered(builds + 2);
    }

    /// #2182: a turn that could not read the head, here for a panic, fails the question that
    /// waited for it. A later question has the owner look once more.
    #[test]
    fn explore_fails_when_the_owners_turn_ends_without_a_result() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("lost"));
        let missing = edits.missing();
        edits
            .state
            .set_architecture_hook_for_tests(Arc::new(|point| {
                assert_ne!(point, "architecture_step_admitted", "a test's panic");
            }));
        edits.wait_fails(&missing);
        edits.state.await_architecture_idle_for_tests();
        assert!(edits.owner().request.is_none());
        assert_eq!(edits.builds(), builds);
        edits.stop_failing();
        assert!(edits.wait(&missing).is_none());
        edits.answered(builds + 1);
    }

    /// #2182: a retiring runtime gives the owner no turn: the wait fails instead of undoing the
    /// retirement, and nothing stays requested.
    #[test]
    fn explore_wait_fails_when_the_runtime_retires() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("late"));
        let missing = edits.missing();
        edits.state.request_retire(|_| true);
        assert!(edits.state.background_lease().is_none());
        edits.wait_fails(&missing);
        assert!(edits.state.background_lease().is_none(), "still retiring");
        edits.state.await_architecture_idle_for_tests();
        assert!(edits.owner().request.is_none());
        assert_eq!(edits.builds(), builds);
        drop(edits.state.admission_lease().unwrap());
        assert!(edits.wait(&missing).is_none());
        edits.answered(builds + 1);
    }

    /// #2182: without an owner nothing is accepted, neither for a wait nor for the overview.
    #[test]
    fn a_request_without_an_owner_thread_fails() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        reconcile_without_architecture(&state);
        assert!(!state.architecture.0.state.lock().unwrap().thread_started);
        let pin = head(&state);
        let rules = CoreRules::Exactly(None);
        for ask in [true, false] {
            state.set_architecture_fault_for_tests("spawn", "no thread".into());
            let reads = state.architecture_reads();
            let error = state
                .architecture_published(pin, (rules, None), reads, ask, &mut || Ok(()))
                .err()
                .unwrap();
            let error = if ask {
                error
            } else {
                let building = error.downcast().unwrap();
                let bound = crate::testing::HANG_BACKSTOP;
                state
                    .architecture_explore_wait(&building, bound, &mut || Ok(()))
                    .expect_err("no owner can build")
            };
            assert!(error.is::<BuildMayPass>(), "{error:#}");
            let owner = state.architecture.0.state.lock().unwrap();
            assert!(owner.request.is_none() && !owner.hinted);
        }
    }

    /// #2182: two questions wait for the same build, and one of them is cancelled: the other
    /// still gets its core, from one build.
    #[test]
    fn a_cancelled_question_leaves_the_build_to_the_other() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("shared"));
        let missing = edits.missing();
        let (waiting, waits) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(held);
        edits
            .state
            .set_architecture_hook_for_tests(Arc::new(move |point| match point {
                "architecture_published_waiting" => {
                    let _ = waiting.send(std::thread::current().id());
                }
                "architecture_step_started" => {
                    let _ = held
                        .lock()
                        .unwrap()
                        .recv_timeout(crate::testing::HANG_BACKSTOP);
                }
                _ => {}
            }));
        std::thread::scope(|scope| {
            let other = scope.spawn(|| edits.wait(&missing));
            let bound = crate::testing::HANG_BACKSTOP;
            while waits.recv_timeout(bound).unwrap() != other.thread().id() {}
            let mut checks = 0;
            let cancelled = edits
                .state
                .architecture_explore_wait(&missing, bound, &mut || {
                    checks += 1;
                    anyhow::ensure!(checks < 3, "cancelled");
                    Ok(())
                });
            assert!(cancelled.unwrap().is_none());
            assert_eq!(edits.builds(), builds);
            drop(release);
            assert!(other.join().unwrap().is_none());
        });
        edits.answered(builds + 1);
    }

    /// #2182: the owner has read rules B, but not recorded them, when a question that saw A
    /// looks up and waits: once they are recorded, A is replaced.
    #[test]
    fn a_wait_ends_for_rules_the_owner_was_already_reading() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("before"));
        let response = edits.state.store.evidence_response_daemon_local().unwrap();
        let before = edits.state.architecture_reads();
        let hash = response.owner_rules_at(None).0.unwrap().content_hash;
        edits.write("", Some("after"));
        let (reached, release) = owner_held(&edits, "architecture_older_sampled");
        edits.state.architecture_hint();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        let pin = response.selected_pin(None).unwrap();
        let rules = CoreRules::Exactly(Some(&hash));
        let missing: ArchitectureBuilding = edits
            .state
            .architecture_published(pin, (rules, None), before, false, &mut || Ok(()))
            .err()
            .unwrap()
            .downcast()
            .unwrap();
        assert!(missing.since.is_some(), "not recorded yet");
        edits.state.architecture_note(&missing);
        drop(release);
        assert!(edits.wait(&missing).is_none());
        edits.answered(builds + 1);
    }

    /// #2182: an owner turn read rules A. Before it decides, B are read and asked for: the late
    /// turn neither builds A nor ends the request for B.
    #[test]
    fn a_turn_that_finishes_late_leaves_the_newer_request() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("before"));
        let (reached, release) = owner_held(&edits, "architecture_older_sampled");
        edits.state.architecture_hint();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        edits.write("", Some("after"));
        edits.observe_only();
        let missing = edits.missing();
        edits.state.architecture_note(&missing);
        drop(release);
        assert!(edits.wait(&missing).is_none());
        edits.explored().unwrap();
        edits.answered(builds + 1);
    }

    /// #2182: the overview's lookup asks under the same lock. It gets a published failure, and
    /// learns of replaced rules instead of asking for the old ones.
    #[test]
    fn the_overviews_lookup_decides_and_asks_at_once() {
        let edits = RulesEdits::new();
        let look_up = |missing: &ArchitectureBuilding, before| {
            edits
                .state
                .architecture_published(
                    missing.pin,
                    (missing.rules.core_rules(), None),
                    before,
                    true,
                    &mut || Ok(()),
                )
                .err()
                .expect("no core")
        };
        edits.write("", Some("before"));
        let before = edits.state.architecture_reads();
        let missing = edits.missing();
        edits.write("", Some("after"));
        edits.turn();
        let builds = edits.builds();
        let replaced: ArchitectureBuilding = look_up(&missing, before).downcast().unwrap();
        assert!(replaced.since.is_none(), "read again");
        assert!(!edits.owner().pending());
        edits.failed_a();
        let key = edits.owner().live.as_ref().unwrap().key.clone();
        let failed = ArchitectureBuilding {
            pin: key.pin,
            rules: WantedRules::Exactly(key.rules_hash),
            ..missing
        };
        let error = look_up(&failed, edits.state.architecture_reads());
        assert!(error.is::<BuildMayPass>(), "{error:#}");
        assert!(!edits.owner().pending());
        assert_eq!(edits.builds(), builds + 1);
    }

    /// #2182: what a call answers whose new read is not finished at the deadline.
    #[test]
    fn an_overdue_read_answers_only_what_the_owner_knows() {
        let edits = RulesEdits::new();
        edits.write("", Some("before"));
        let waited = edits.missing();
        let overdue = |expected, need| {
            edits
                .state
                .architecture_overdue(&waited, expected, |_| need)
        };
        // The owner has not read the rules file the call waited for, nor a later one.
        assert!(overdue(None, CoreNeed::Exact).is_none());
        let (reached, release) = owner_held(&edits, "architecture_build_started");
        edits.write("", Some("after"));
        edits.state.architecture_hint();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        // The rules file does not move the basis.
        let decided = edits
            .state
            .architecture_overdue(&waited, Some(waited.pin), |_| {
                let closes = edits.state.runtime.try_lock();
                assert!(closes.is_err(), "closing cannot begin during the decision");
                CoreNeed::Exact
            });
        let Some(Overdue::Building(now)) = decided else {
            panic!("the other rules' build runs");
        };
        assert_eq!(now.pin, waited.pin);
        assert_ne!(now.rules, waited.rules);
        for need in [CoreNeed::No, CoreNeed::Unknown] {
            assert!(overdue(None, need).is_none(), "{need:?}");
        }
        // Both rules files map no imports, so the first core answers a directory's structure.
        assert!(overdue(None, CoreNeed::Mapped).is_none());
        let other = IndexPin {
            index_revision: waited.pin.index_revision - 1,
            ..waited.pin
        };
        let Some(Overdue::Moved(head)) = overdue(Some(other), CoreNeed::No) else {
            panic!("the pin is checked first");
        };
        assert_eq!(head, waited.pin);
        // A busy owner settles nothing, and is not waited for.
        let busy = edits.owner();
        assert!(overdue(None, CoreNeed::Exact).is_none());
        drop(busy);
        drop(release);
        edits.state.await_architecture_idle_for_tests();
        // The build of the other rules has finished: nothing is being built.
        assert!(overdue(None, CoreNeed::Exact).is_none());
        edits.write("", None);
        edits.turn();
        let broken = edits
            .state
            .architecture_overdue(&waited, None, |rules| match rules {
                RulesFile::Broken => CoreNeed::Mapped,
                _ => panic!("the file does not load"),
            });
        assert!(broken.is_none(), "the core of no mappings answers");
        // Nor is a result published when the checkout was released.
        edits.write("", Some("third"));
        let third = edits.missing();
        edits.observe_only();
        assert!(overdue(Some(other), CoreNeed::No).is_some());
        let ready = std::mem::replace(
            &mut *edits.state.runtime.lock().unwrap(),
            super::super::worker::RuntimeState::Closing,
        );
        assert!(overdue(Some(other), CoreNeed::No).is_none(), "it closes");
        assert!(overdue(None, CoreNeed::Exact).is_none());
        *edits.state.runtime.lock().unwrap() = ready;
        edits.owner().shutdown = true;
        assert!(overdue(Some(other), CoreNeed::No).is_none(), "it is closed");
        assert!(overdue(None, CoreNeed::Exact).is_none());
        edits.wait_fails(&third);
    }

    /// #1865: a rules file wake is spent by its step, so contention in the step's comparison
    /// still leaves the owner a turn, which finds the changed rules.
    #[test]
    fn contention_after_a_step_does_not_lose_a_rules_change() {
        rules_return_after(|edits| {
            let fault = &edits.state.architecture.0.fault;
            *fault.lock().unwrap() = Some(("step_read", "storage_busy: test".into()));
            edits.step();
            assert!(fault.lock().unwrap().is_none(), "the comparison failed");
        });
    }

    /// #1865: an owner turn that was already due can read changed rules before any step does.
    #[test]
    fn an_owner_turn_before_the_step_does_not_lose_the_rules_return() {
        rules_return_after(|edits| edits.turn());
    }

    /// #1865: the owner keeps the core of a file that then breaks. Once the broken file is
    /// deleted, that core no longer answers, although no step ever saw the file.
    #[test]
    fn a_rules_file_deleted_after_it_broke_gets_its_build() {
        for app in ["", "nested"] {
            let edits = RulesEdits::new();
            let builds = edits.builds();
            edits.write(app, Some("valid"));
            edits.turn();
            edits.answered(builds + 1);
            edits.write(app, None);
            edits.turn();
            assert_eq!(edits.builds(), builds + 1, "a broken file keeps the core");
            edits.remove(app);
            edits.step();
            edits.answered(builds + 2);
        }
    }

    /// A rules file that does not load needs no build while a core of the head is published,
    /// however many steps read it.
    #[test]
    fn a_broken_rules_file_settles_without_a_build() {
        for app in ["", "nested"] {
            let edits = RulesEdits::new();
            edits.write(app, Some("valid"));
            edits.step();
            edits.state.await_architecture_idle_for_tests();
            let builds = edits.builds();
            edits.write(app, None);
            for _ in 0..3 {
                edits.step();
                edits.state.await_architecture_idle_for_tests();
                assert!(!edits.state.architecture_owes(head(&edits.state)));
            }
            assert_eq!(edits.builds(), builds);
        }
    }

    /// #1876: a retirement requested between a step's hint and the owner's turn ends that turn
    /// without a build. Once a read cancels the retirement, the next step has it built.
    #[test]
    fn a_cancelled_retirement_leaves_its_build_owed() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        let (reached, release) = hold_at(&edits.state, "architecture_step_started", 0);
        edits.write("", Some("new"));
        edits.step();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        assert!(matches!(
            edits.state.request_retire(|_| true),
            RetireOutcome::Requested
        ));
        drop(release);
        edits.state.await_architecture_idle_for_tests();
        assert_eq!(edits.builds(), builds, "a retiring runtime builds nothing");
        drop(edits.state.admission_lease().unwrap());
        edits.step();
        edits.answered(builds + 1);
    }

    /// #1876: a build that contention stopped through all its retries stays owed. It never
    /// keeps the runtime from retiring, and the next step has it built.
    #[test]
    fn a_build_that_ran_out_of_retries_stays_owed_and_lets_the_runtime_retire() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.fail_next_build("storage_busy: test");
        edits.write("", Some("new"));
        edits.step();
        edits.state.await_architecture_idle_for_tests();
        edits.stop_failing();
        assert_eq!(edits.builds(), builds + 1);
        assert!(edits.state.architecture_owes(head(&edits.state)));
        assert_eq!(edits.state.leases(), 0);
        assert!(matches!(
            edits.state.request_retire(|_| true),
            RetireOutcome::Requested
        ));
        edits.state.architecture_hint_after_step();
        edits.state.await_architecture_idle_for_tests();
        assert_eq!(edits.builds(), builds + 1, "no turn while retiring");
        drop(edits.state.admission_lease().unwrap());
        edits.step();
        edits.answered(builds + 2);
    }

    /// #1877: a failure that may pass answers until its next attempt is due. A step then starts
    /// one build at a time, each wait longer than the last, until one succeeds.
    #[test]
    fn a_failure_that_may_pass_is_built_again_ever_more_rarely() {
        let edits = RulesEdits::new();
        let mut builds = edits.builds();
        edits.write("", Some("new"));
        for failures in 1..=3 {
            if failures == 1 {
                edits.fail_next_build("an ordinary fault");
            } else {
                edits.stop_failing();
                edits
                    .state
                    .set_architecture_fault_for_tests("every", "an ordinary fault".into());
            }
            builds += 1;
            for _ in 0..3 {
                edits.step();
                edits.state.await_architecture_idle_for_tests();
                assert_eq!(
                    edits.builds(),
                    builds,
                    "one build, then none until it is due"
                );
            }
            assert!(!edits.state.architecture_owes(head(&edits.state)));
            assert!(edits.explored().is_err());
            assert_eq!(edits.make_later_due(), failures);
        }
        // Explore keeps the failure while an attempt runs, and an attempt that contention
        // stops has no quick retries: the next step makes it again.
        let (reached, release) = hold_at(&edits.state, "architecture_build_started", 0);
        edits
            .state
            .set_architecture_fault_for_tests("prepare", "storage_busy: test".into());
        edits.step();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        let error = edits.explored().err().unwrap();
        assert!(error.downcast_ref::<ArchitectureBuilding>().is_none());
        drop(release);
        edits.state.await_architecture_idle_for_tests();
        assert_eq!(edits.builds(), builds + 1);
        edits.step();
        edits.answered(builds + 2);
        assert!(
            edits
                .state
                .architecture
                .0
                .state
                .lock()
                .unwrap()
                .later
                .is_none()
        );
    }

    #[test]
    fn later_attempts_wait_twice_as_long_up_to_an_hour() {
        let minutes: Vec<_> = [1, 2, 3, 4, 5, 6, 7, 8, 33, u32::MAX]
            .into_iter()
            .map(|failures| Later::wait(failures).as_secs() / 60)
            .collect();
        assert_eq!(minutes, [1, 2, 4, 8, 16, 32, 60, 60, 60, 60]);
    }

    /// #1877: rules A fail, change to B or to a file that does not load, and return before
    /// anything else is built. Their failure answers again, and is built again at once.
    #[test]
    fn a_failure_whose_rules_return_is_built_again() {
        for other in [Some("b"), None] {
            let edits = RulesEdits::new();
            let builds = edits.builds();
            edits.failed_a();
            edits.write("", other);
            edits.observe_only();
            edits.write("", Some("a"));
            edits.step();
            edits.answered(builds + 2);
        }
    }

    /// #1877: a directory's structure reads the core of no rules while the file does not load.
    /// The failure of the file's earlier rules does not stand in for that core.
    #[test]
    fn a_broken_file_after_a_failure_that_may_pass_gets_its_core() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.failed_a();
        edits.write("", None);
        edits.step();
        edits.state.await_architecture_idle_for_tests();
        assert_eq!(edits.builds(), builds + 2);
        let pin = head(&edits.state);
        let structure = edits.state.architecture_published(
            pin,
            (CoreRules::Exactly(None), Some(&[])),
            edits.state.architecture_reads(),
            false,
            &mut || Ok(()),
        );
        assert!(structure.is_ok(), "{:?}", structure.err());
        assert!(!edits.state.architecture_owes(pin));
        edits.write("", Some("a"));
        edits.step();
        edits.answered(builds + 3);
    }

    /// #1877: a build that panics every time waits for its next attempt like any failure that
    /// may pass, also when its rules changed and returned.
    #[test]
    fn a_build_that_panics_every_time_is_not_built_in_a_loop() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("a"));
        edits.state.set_architecture_hook_for_tests(Arc::new(|at| {
            assert_ne!(at, "resolving", "injected build panic");
        }));
        let fails_once_more = |builds: usize, failures: u32| {
            for _ in 0..3 {
                edits.step();
                edits.state.await_architecture_idle_for_tests();
                assert_eq!(edits.builds(), builds);
            }
            assert!(edits.explored().is_err());
            assert_eq!(edits.make_later_due(), failures);
        };
        fails_once_more(builds + 1, 1);
        fails_once_more(builds + 2, 2);
        edits.write("", Some("b"));
        edits.observe_only();
        edits.write("", Some("a"));
        fails_once_more(builds + 3, 1);
    }

    /// #1877: a failure that the same head and rules repeat is never built again.
    #[test]
    fn a_failure_that_repeats_is_not_built_again() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.fail_next_build("bounded_work: a test bound");
        edits.write("", Some("new"));
        for _ in 0..3 {
            edits.step();
            edits.state.await_architecture_idle_for_tests();
            assert_eq!(edits.builds(), builds + 1);
            assert!(edits.explored().is_err());
        }
        assert!(
            edits
                .state
                .architecture
                .0
                .state
                .lock()
                .unwrap()
                .later
                .is_none()
        );
    }

    /// #1877: an attempt that is due takes no lease, so the runtime can retire, and a retiring
    /// runtime does not start it.
    #[test]
    fn a_due_later_attempt_lets_the_runtime_retire() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.fail_next_build("an ordinary fault");
        edits.write("", Some("new"));
        edits.step();
        edits.state.await_architecture_idle_for_tests();
        edits.make_later_due();
        assert_eq!(edits.state.leases(), 0);
        assert!(matches!(
            edits.state.request_retire(|_| true),
            RetireOutcome::Requested
        ));
        edits.state.architecture_hint_after_step();
        edits.state.await_architecture_idle_for_tests();
        assert_eq!(edits.builds(), builds + 1);
    }

    /// #1877: rules that change while the last quick retry waits are built with all retries:
    /// one contended build does not leave them to the next step.
    #[test]
    fn rules_changed_during_the_last_wait_start_with_all_retries() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("old"));
        edits.observe_only();
        {
            // The old rules' last retry is due soon.
            let mut state = edits.state.architecture.0.state.lock().unwrap();
            state.retries = CONTENTION_RETRIES;
            state.retry_at = Some(Instant::now() + CONTENTION_RETRY);
        }
        edits.write("", Some("new"));
        edits
            .state
            .set_architecture_fault_for_tests("prepare", "storage_busy: test".into());
        edits.step();
        edits.settle_retrying_at_once();
        edits.answered(builds + 2);
    }

    /// #1877: the same when they change during the last attempt itself.
    #[test]
    fn rules_changed_during_the_last_attempt_start_with_all_retries() {
        for old_failure in ["storage_busy: test", "an ordinary fault"] {
            let edits = RulesEdits::new();
            let builds = edits.builds();
            let (reached, release) = hold_at(&edits.state, "architecture_build_started", 0);
            edits.write("", Some("old"));
            edits.step();
            reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
            edits.state.architecture.0.state.lock().unwrap().retries = CONTENTION_RETRIES;
            edits
                .state
                .set_architecture_fault_for_tests("every", old_failure.into());
            edits.write("", Some("new"));
            edits.step();
            // The new rules' first build is contended too.
            let state = Arc::downgrade(&edits.state);
            let failed = AtomicBool::new(false);
            edits
                .state
                .set_architecture_hook_for_tests(Arc::new(move |at| {
                    if at == "architecture_build_started"
                        && !failed.swap(true, Ordering::AcqRel)
                        && let Some(state) = state.upgrade()
                    {
                        state.set_architecture_fault_for_tests(
                            "prepare",
                            "storage_busy: test".into(),
                        );
                    }
                }));
            drop(release);
            edits.settle_retrying_at_once();
            edits.answered(builds + 3);
        }
    }

    /// #1877: a panic in a build whose rules changed meanwhile is a failure of old rules. It is
    /// not published, where it would take the place of the head's core.
    /// That holds when a step read the change, when contention stopped the step's read, when no
    /// step has read it yet, and when the owner's own read after the panic is the older one.
    /// `change` runs while the owner is held at `point`, in the build or in that read.
    fn a_panic_of_old_rules_is_not_published(point: &'static str, change: impl Fn(&RulesEdits)) {
        let edits = RulesEdits::new();
        let (pin, builds) = (head(&edits.state), edits.builds());
        // The first build is held, then panics; the second is held before it reads anything.
        let (entered, reached) = mpsc::channel();
        let (release_first, first) = mpsc::channel::<()>();
        let (release_second, second) = mpsc::channel::<()>();
        let holds = Mutex::new(vec![("architecture_build_started", second), (point, first)]);
        let panicked = AtomicBool::new(false);
        edits
            .state
            .set_architecture_hook_for_tests(Arc::new(move |at| {
                let held = {
                    let mut holds = holds.lock().unwrap();
                    // The first build passes its own start.
                    let next = holds.last().is_some_and(|(point, _)| *point == at);
                    next.then(|| holds.pop()).flatten()
                };
                if let Some((_, held)) = held {
                    entered.send(()).unwrap();
                    let _ = held.recv_timeout(crate::testing::HANG_BACKSTOP);
                }
                if at == "resolving" {
                    let again = panicked.swap(true, Ordering::AcqRel);
                    assert!(again, "injected build panic");
                }
            }));
        edits.write("", Some("old"));
        edits.step();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        edits.write("", Some("new"));
        change(&edits);
        drop(release_first);
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        assert_eq!(head(&edits.state), pin, "only the rules changed");
        let kept = edits
            .state
            .architecture_look_up(pin, CoreRules::Exactly(None));
        assert!(kept.is_ok(), "the head's core: {:?}", kept.err());
        drop(release_second);
        edits.answered(builds + 2);
    }

    #[test]
    fn a_panic_after_the_rules_changed_is_not_published() {
        a_panic_of_old_rules_is_not_published("resolving", RulesEdits::step);
    }

    #[test]
    fn a_panic_after_a_contended_step_is_not_published() {
        a_panic_of_old_rules_is_not_published("resolving", |edits| {
            let fault = &edits.state.architecture.0.fault;
            *fault.lock().unwrap() = Some(("step_read", "storage_busy: test".into()));
            edits.step();
            assert!(fault.lock().unwrap().is_none(), "the comparison failed");
        });
    }

    #[test]
    fn a_panic_before_a_step_reads_the_new_rules_is_not_published() {
        a_panic_of_old_rules_is_not_published("resolving", |_| {});
    }

    #[test]
    fn a_step_that_reads_newer_rules_than_the_read_after_a_panic_wins() {
        a_panic_of_old_rules_is_not_published("architecture_rules_read", RulesEdits::step);
    }

    /// #1877: rules that change and return end the episode of the base that a build borrowed, so
    /// its panic is not published, although the rules it was built from are current again.
    #[test]
    fn a_panic_of_a_build_whose_base_episode_ended_is_not_published() {
        a_panic_of_old_rules_is_not_published("resolving", |edits| {
            // The build starts from nothing here; have it hold a base's flag, as a borrower does.
            edits
                .state
                .architecture
                .0
                .state
                .lock()
                .unwrap()
                .running
                .as_mut()
                .unwrap()
                .base_cancelled = Some(Arc::default());
            edits.observe_only();
            edits.write("", Some("old"));
            edits.observe_only();
        });
    }

    /// #1877: rules B are built, change to A, and return once A's build has read them for the
    /// last time. A's core is not published: B's stays, and nothing is built again.
    #[test]
    fn a_core_whose_rules_changed_after_its_last_read_does_not_replace_the_heads() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("b"));
        edits.step();
        edits.answered(builds + 1);
        let (reached, release) = hold_at(&edits.state, "architecture_build_judged", 0);
        edits.write("", Some("a"));
        edits.step();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        edits.write("", Some("b"));
        edits.step();
        drop(release);
        edits.answered(builds + 2);
    }

    /// #1877: when a due attempt panics and so does the read that follows it, the failure already
    /// published stays, and the next attempt waits as after any other failed one: worker steps
    /// before that build nothing.
    #[test]
    fn a_due_attempt_that_cannot_be_judged_waits_for_the_next() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.write("", Some("new"));
        edits.state.set_architecture_hook_for_tests(Arc::new(|at| {
            assert_ne!(at, "resolving", "injected build panic");
        }));
        edits.step();
        edits.state.await_architecture_idle_for_tests();
        assert_eq!(edits.make_later_due(), 1);
        edits.state.set_architecture_hook_for_tests(Arc::new(|at| {
            assert_ne!(at, "resolving", "injected build panic");
            assert_ne!(at, "architecture_before_recheck", "injected read panic");
        }));
        for _ in 0..3 {
            edits.step();
            edits.state.await_architecture_idle_for_tests();
            assert_eq!(edits.builds(), builds + 2);
        }
        assert!(edits.explored().is_err());
        assert_eq!(edits.make_later_due(), 2);
        edits.stop_failing();
        edits.step();
        edits.answered(builds + 3);
    }

    /// #1877: when the read that follows a panicked build fails too, here by a panic of its own,
    /// the owner tries again a bounded number of times, publishes nothing, and still builds
    /// once the fault is gone.
    #[test]
    fn a_panic_whose_rules_cannot_be_read_again_is_retried_on_a_bound() {
        let edits = RulesEdits::new();
        let builds = edits.builds();
        edits.state.set_architecture_hook_for_tests(Arc::new(|at| {
            assert_ne!(at, "resolving", "injected build panic");
            assert_ne!(at, "architecture_before_recheck", "injected read panic");
        }));
        edits.write("", Some("new"));
        // The turn sees new rules and starts their retries over.
        edits.step();
        edits.state.await_architecture_idle_for_tests();
        assert_eq!(edits.builds(), builds + 1 + CONTENTION_RETRIES as usize);
        // A question gets the failure at once (#2182).
        let read = edits.explored().err().unwrap();
        assert!(read.is::<BuildMayPass>(), "{read:#}");
        edits.stop_failing();
        edits.step();
        edits.state.await_architecture_idle_for_tests();
        edits.answered(edits.builds());
    }

    /// #1877: context added to a busy error does not make it an ordinary fault, and text that
    /// only looks like one in a cause does not make a fault contention.
    #[test]
    fn contention_is_recognised_by_type_anywhere_in_the_chain() {
        use anyhow::anyhow;
        let busy = || anyhow::Error::from(crate::store::topology::StorageBusy);
        assert!(contention(&busy()));
        assert!(contention(&busy().context("reading").context("building")));
        assert!(contention(
            &anyhow::Error::from(crate::store::RebuildInProgress {
                since: std::time::SystemTime::now(),
                documents: 1
            })
            .context("building")
        ));
        assert!(!contention(
            &anyhow!("storage_busy: SQLite lock contention").context("building")
        ));
        assert!(!contention(&anyhow!("an ordinary fault")));
    }

    /// #1865: when contention stops the comparison at a new head, the owner's own turn reads
    /// that head, so nothing stays owed once it is built.
    #[test]
    fn a_new_head_behind_a_contended_comparison_settles_without_another_step() {
        let edits = RulesEdits::new();
        let (before, builds) = (head(&edits.state), edits.builds());
        std::fs::write(edits.root.join("src/lib.rs"), "pub fn moved() {}\n").unwrap();
        edits
            .state
            .store
            .enqueue_request(&crate::indexer::IndexOptions::new(edits.root.clone()), None)
            .unwrap();
        *edits.state.architecture.0.fault.lock().unwrap() =
            Some(("step_read", "storage_busy: test".into()));
        edits.step();
        assert_ne!(head(&edits.state), before);
        edits.answered(builds + 1);
    }

    /// What the owner has published, the paths it recorded and the comparisons it made.
    fn published_state(state: &DaemonState) -> (usize, usize, usize) {
        let owner = &state.architecture.0;
        (
            owner.state.lock().unwrap().published.len(),
            owner.paths.lock().unwrap().len(),
            owner.verified.load(Ordering::Acquire),
        )
    }

    #[test]
    fn architecture_incremental_worker_rules_observations_cancel_borrowed_base() {
        let (_tmp, store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        let root = std::path::Path::new(store.workspace_root());
        std::fs::remove_file(root.join("a.js")).unwrap();
        for (path, text) in [
            ("main.rs", "fn main() { let value = 1; }\n"),
            ("one.rs", "pub fn one() {}\n"),
            ("two.rs", "pub fn two() {}\n"),
            ("three.rs", "pub fn three() {}\n"),
        ] {
            std::fs::write(root.join(path), text).unwrap();
        }
        let rules_path = root.join(".trellis/rules.toml");
        std::fs::create_dir_all(rules_path.parent().unwrap()).unwrap();
        let rules_a = "version=1\n[layers.code]\norder=1\npaths=['**/*.rs']\n";
        let rules_b = "version=1\n[layers.other]\norder=1\npaths=['**/*.rs']\n";
        std::fs::write(&rules_path, rules_a).unwrap();
        state.worker_step().unwrap();
        state.await_architecture_idle_for_tests();
        let original = head(&state);
        let before_paths = state.architecture_build_paths_for_tests().len();
        let before_compared = state.architecture_verified_for_tests();
        assert_eq!(before_paths, 1);
        assert_eq!(before_compared, 1);
        assert!(state.architecture_differences_for_tests().is_empty());

        let (reached, release) = hold_at(&state, "architecture_read_b", 0);
        std::fs::write(root.join("main.rs"), "fn main() { let value = 2; }\n").unwrap();
        store
            .enqueue_request(&crate::indexer::IndexOptions::new(root.to_owned()), None)
            .unwrap();
        state.worker_step().unwrap();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        let pin = head(&state);
        assert_ne!(pin, original);
        assert_eq!(state.leases(), 0, "read A ended before the owner was held");

        // Drive the real post-step observer at the unchanged selected head, while
        // the owner already holds a base Arc but no read can hide the rules edits.
        for rules in [rules_b, rules_a] {
            std::fs::write(&rules_path, rules).unwrap();
            state.worker_step().unwrap();
            assert_eq!(head(&state), pin);
            let live = crate::rules::load(root).unwrap().unwrap().content_hash;
            assert_eq!(
                state
                    .architecture
                    .0
                    .state
                    .lock()
                    .unwrap()
                    .live
                    .as_ref()
                    .map(|live| live.key.clone()),
                Some(CoreKey {
                    pin,
                    rules_hash: Some(live)
                })
            );
        }
        drop(release);
        state.await_architecture_idle_for_tests();

        let attempts: Vec<_> = state
            .architecture_attempts_for_tests()
            .into_iter()
            .filter(|attempt| attempt.pin == pin)
            .collect();
        let stopped = &attempts[0];
        assert_eq!(stopped.base, Some(original));
        assert!(
            !stopped.compared && !stopped.published,
            "an observed rules episode cancels the borrowed base: {stopped:?}"
        );
        assert_eq!(stopped.full_retries, 0);
        assert!(matches!(
            stopped.path,
            ArchitectureBuildPath::Incremental { .. }
        ));
        assert_eq!(attempts.len(), 2, "{attempts:?}");
        let next = &attempts[1];
        assert_eq!(next.base, None);
        assert_eq!(next.path, ArchitectureBuildPath::Full(FullReason::NoBase));
        assert!(next.compared && next.published);
        assert_eq!(
            state.architecture_build_paths_for_tests().len(),
            before_paths + 1
        );
        assert_eq!(state.architecture_verified_for_tests(), before_compared + 1);
        assert!(state.architecture_differences_for_tests().is_empty());
    }

    /// #1301: a stop keeps its precedence over a cause that would repeat, as in a turn's own
    /// outcome handling.
    #[test]
    fn a_stopped_build_is_never_kept_whatever_its_cause() {
        let stopped = anyhow::Error::from(crate::store::SelectedIntegrity("corrupt".into()))
            .context("cancelled: architecture read not admitted");
        assert!(CoreFailure::repeats(&stopped));
        assert!(cancelled(&stopped));
        assert!(!kept(&stopped));
        let repeats = anyhow::Error::from(crate::store::SelectedIntegrity("corrupt".into()));
        assert!(kept(&repeats));
        assert!(!kept(&anyhow::anyhow!("storage_busy: index read")));
    }

    #[test]
    fn a_boundary_read_cannot_reclassify_a_stopped_build() {
        for error in [
            anyhow::anyhow!("cancelled: stopped"),
            anyhow::Error::from(crate::store::SelectedIntegrity("corrupt".into()))
                .context("cancelled: read not admitted"),
            anyhow::Error::from(crate::store::topology::StorageBusy),
        ] {
            let expected = format!("{error:#}");
            let result = recheck_build(Err(error), || {
                panic!("a stopped build admits no boundary read")
            });
            assert_eq!(format!("{:#}", result.err().unwrap()), expected);
        }
    }

    /// #1301: the runtime retires between read A and read B. Read B gets no lease, so the
    /// build stops: nothing is published, no path is recorded, and verify mode compares
    /// nothing.
    #[test]
    fn a_retirement_before_read_b_stops_the_build_and_publishes_nothing() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        let (reached, release) = hold_at(&state, "architecture_read_b", 0);
        state.worker_step().unwrap();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        // Read A ended, so nothing holds a lease and the retirement goes ahead.
        assert_eq!(state.leases(), 0);
        assert!(matches!(
            state.request_retire(|_| true),
            RetireOutcome::Requested
        ));
        drop(release);
        state.await_architecture_idle_for_tests();
        assert_eq!(state.architecture_builds_for_tests(), 1);
        assert_eq!(published_state(&state), (0, 0, 0));
    }

    /// #1301: read B's admission fails with an integrity cause, which the build reports as
    /// stopped. Nothing is published or recorded for it and verify mode compares nothing; the
    /// next turn builds the head again and publishes that.
    #[test]
    fn a_read_b_admission_failure_stops_the_build_and_publishes_nothing() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        let (reached, release) = mpsc::channel::<()>();
        let (go, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let faulted = Arc::downgrade(&state);
        let turns = std::sync::atomic::AtomicUsize::new(0);
        state.set_architecture_hook_for_tests(Arc::new(move |at| match at {
            "architecture_read_b" => {
                if let Some(state) = faulted.upgrade() {
                    *state.architecture.0.admission_fault.lock().unwrap() =
                        Some("corrupt admitted read".into());
                }
            }
            // The second turn: the first one's outcome has been handled.
            "architecture_step_started" if turns.fetch_add(1, Ordering::AcqRel) == 1 => {
                let _ = reached.send(());
                let _ = held
                    .lock()
                    .unwrap()
                    .recv_timeout(crate::testing::HANG_BACKSTOP);
            }
            _ => {}
        }));
        state.worker_step().unwrap();
        release.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        assert_eq!(state.architecture_builds_for_tests(), 1);
        assert_eq!(published_state(&state), (0, 0, 0));
        state.set_architecture_hook_for_tests(Arc::new(|_| {}));
        drop(go);
        state.await_architecture_idle_for_tests();
        assert_eq!(state.architecture_builds_for_tests(), 2);
        assert_eq!(published_state(&state), (1, 1, 1));
    }

    /// A stopped oracle is not a completed full success. The operation publishes nothing;
    /// the next turn independently builds and verifies the same head.
    #[test]
    fn a_stopped_verify_build_compares_nothing_and_the_next_turn_builds() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        let faulted = Arc::downgrade(&state);
        let injected = AtomicBool::new(false);
        state.set_architecture_hook_for_tests(Arc::new(move |at| {
            if at == "architecture_verify_started"
                && !injected.swap(true, Ordering::AcqRel)
                && let Some(state) = faulted.upgrade()
            {
                *state.architecture.0.admission_fault.lock().unwrap() =
                    Some("corrupt admitted read".into());
            }
        }));
        state.worker_step().unwrap();
        state.await_architecture_idle_for_tests();
        assert_eq!(state.architecture_builds_for_tests(), 2);
        assert_eq!(published_state(&state), (1, 1, 1));
        let attempts = state.architecture_attempts_for_tests();
        assert!(!attempts[0].compared);
        assert!(!attempts[0].published);
        assert_eq!(attempts[0].full_retries, 0);
        let head = head(&state);
        let owner = state.architecture.0.state.lock().unwrap();
        assert!(matches!(
            owner.published.as_slice(),
            [Published {
                key: CoreKey { pin, .. },
                outcome: Ok(_),
                ..
            }] if *pin == head
        ));
    }

    /// #798: measuring reports each measured document, so a read during it sees the count
    /// move, and its `building` answer carries that progress.
    #[test]
    fn measuring_reports_each_measured_document() {
        let (_tmp, _store, state, _roots, identity) =
            crate::http::exceptional_recovery_tests::fixture();
        std::fs::write(identity.root.join("b.js"), "function b() {}\n").unwrap();
        std::fs::write(identity.root.join("c.js"), "function c() {}\n").unwrap();
        // The first report is the phase's start; the second is the first measured document.
        let (reached, release) = hold_at(&state, "measuring", 1);
        state.worker_step().unwrap();
        reached.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        let pin = head(&state);
        let error = state
            .architecture_core(pin, CoreRules::Any, Duration::ZERO, &mut || Ok(()))
            .err()
            .expect("the core is still building");
        let building = error.downcast_ref::<ArchitectureBuilding>().unwrap();
        assert_eq!(
            building.progress,
            Some(ArchitectureProgress {
                phase: "measuring",
                completed: 1,
                total: 3,
            })
        );
        assert_eq!(
            building.message(),
            "Architecture is being computed for this revision (measuring 1 of 3); retry shortly"
        );
        drop(release);
        assert!(
            state
                .architecture_core(
                    pin,
                    CoreRules::Any,
                    crate::testing::HANG_BACKSTOP,
                    &mut || Ok(())
                )
                .is_ok()
        );
        assert_eq!(state.architecture_builds_for_tests(), 1);
    }
}

#[cfg(test)]
mod owner_state_tests {
    use super::*;

    fn pin(revision: u64) -> IndexPin {
        IndexPin {
            index_generation: uuid::Uuid::nil(),
            index_revision: revision,
        }
    }
    fn published(revision: u64) -> Published {
        Published {
            key: CoreKey {
                pin: pin(revision),
                rules_hash: None,
            },
            outcome: Err(CoreFailure::panicked()),
            report_once: false,
            specifiers: Vec::new(),
        }
    }
    /// #1131 review: an outcome published between the owner's observations, here a kept
    /// `bounded_work` failure of a build that ran through a mapping, never answers a read that
    /// resolves through no mappings. The read asks for no file's core instead.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_kept_failure_of_other_mappings_published_during_a_lookup_never_answers() {
        let (_tmp, _store, state, _roots, _identity) =
            crate::http::exceptional_recovery_tests::fixture();
        state.worker_step().unwrap();
        state.await_architecture_idle_for_tests();
        let pin = state
            .store
            .evidence_response_daemon_local()
            .and_then(|response| response.selected_pin(None))
            .unwrap();
        state.architecture.0.state.lock().unwrap().published.clear();
        let weak = Arc::downgrade(&state);
        let injected = Arc::new(AtomicBool::new(false));
        let once = injected.clone();
        state.set_architecture_hook_for_tests(Arc::new(move |at| {
            if at != "architecture_mapped_lookup_missed" || once.swap(true, Ordering::AcqRel) {
                return;
            }
            let Some(state) = weak.upgrade() else {
                return;
            };
            state
                .architecture
                .0
                .state
                .lock()
                .unwrap()
                .publish(Published {
                    key: CoreKey {
                        pin,
                        rules_hash: Some("mapped".into()),
                    },
                    outcome: Err(CoreFailure::of(&anyhow::anyhow!(
                        "bounded_work: reference owner lookup"
                    ))),
                    report_once: false,
                    specifiers: vec![crate::architecture_inputs::SpecifierMapping {
                        prefix: "web:".into(),
                        dir: Some("b".into()),
                        ..Default::default()
                    }],
                });
        }));
        let answer = state.architecture_core_mapped(
            pin,
            &[],
            CoreRules::Exactly(None),
            Duration::ZERO,
            &mut || Ok(()),
        );
        assert!(
            injected.load(Ordering::Acquire),
            "the hook published the failure"
        );
        match answer {
            Ok(core) => assert!(core.specifiers().is_empty()),
            Err(error) => assert!(
                error.downcast_ref::<ArchitectureBuilding>().is_some(),
                "the kept failure of other mappings answered: {error:#}"
            ),
        }
        state.set_architecture_hook_for_tests(Arc::new(|_| {}));
        state.await_architecture_idle_for_tests();
    }

    /// #851 review: a core answers a rule read only under exactly its own rules file. A core
    /// built with a file never answers a read of the checkout once the file is removed, nor a
    /// core built without one a read under a file; a read that uses no rules takes either.
    #[test]
    fn a_core_answers_only_reads_of_its_own_rules_state() {
        let mut ruled = published(1);
        ruled.key.rules_hash = Some("h".into());
        let unruled = published(1);
        for (core, built) in [(&ruled, Some("h")), (&unruled, None)] {
            assert!(core.answers(pin(1), CoreRules::Any));
            assert!(core.answers(pin(1), CoreRules::Exactly(built)));
            assert!(!core.answers(pin(2), CoreRules::Exactly(built)));
        }
        assert!(!ruled.answers(pin(1), CoreRules::Exactly(None)));
        assert!(!unruled.answers(pin(1), CoreRules::Exactly(Some("h"))));
        assert!(!ruled.answers(pin(1), CoreRules::Exactly(Some("other"))));
        let mut state = OwnerState::default();
        state.published.push(ruled);
        assert!(state.answer(pin(1), CoreRules::Exactly(None)).is_none());
        assert!(state.answer(pin(1), CoreRules::Any).is_some());
    }

    /// #1313 T10b: a turn skips the head's build only for a catch-up of that same head, never
    /// for a catch-up of another revision or none, never again once a unit of it ended
    /// without publishing that head, and never on a queue read older than a unit's end.
    #[test]
    fn the_head_build_defers_only_to_a_catch_up_of_that_same_head() {
        let mut state = OwnerState::default();
        assert!(state.defers_for_catchup(pin(5), Some(pin(5)), 0));
        assert!(!state.defers_for_catchup(pin(5), Some(pin(4)), 0));
        assert!(!state.defers_for_catchup(pin(5), None, 0));
        // A catch-up unit ended after this turn read the queue.
        state.catchup_settles = 1;
        assert!(!state.defers_for_catchup(pin(5), Some(pin(5)), 0));
        assert!(state.defers_for_catchup(pin(5), Some(pin(5)), 1));
        // A unit ended without publishing head 5: 5 builds, a later head may defer again.
        state.ask_for(pin(5));
        assert!(!state.defers_for_catchup(pin(5), Some(pin(5)), 1));
        assert!(state.defers_for_catchup(pin(6), Some(pin(6)), 1));
    }

    fn revisions(state: &OwnerState) -> Vec<u64> {
        state
            .published
            .iter()
            .map(|p| p.key.pin.index_revision)
            .collect()
    }

    fn live(key: &CoreKey) -> Live {
        Live {
            read: 0,
            key: key.clone(),
            unreadable: false,
            specifiers: Vec::new(),
        }
    }

    #[test]
    fn borrowed_base_transition_after_a_check_is_rejected_at_final_admission() {
        let original = CoreKey {
            pin: pin(2),
            rules_hash: Some("A".into()),
        };
        let mut other_rules = original.clone();
        other_rules.rules_hash = Some("B".into());
        let mut other_generation = original.clone();
        other_generation.pin.index_generation = uuid::Uuid::from_u128(1);
        for changed in [other_rules, other_generation] {
            let mut state = OwnerState::default();
            state.observe(live(&original));
            let base_cancelled = Arc::new(AtomicBool::new(false));
            state.running = Some(Running {
                pin: original.pin,
                rules_hash: original.rules_hash.clone(),
                progress: None,
                base_cancelled: Some(base_cancelled.clone()),
                specifiers: Vec::new(),
            });
            let mut same_episode = original.clone();
            same_episode.pin.index_revision += 1;
            state.observe(live(&same_episode));
            check_base_episode(Some(&base_cancelled)).unwrap();

            // The last sampled compute check passed. Both transitions now take
            // place before the lock-owned final admission, without another check.
            state.observe(live(&changed));
            state.observe(live(&original));
            let error = state.finish_running().unwrap_err();
            assert_eq!(
                error.to_string(),
                "cancelled: architecture base episode ended"
            );
            assert!(state.running.is_none());
            assert!(base_cancelled.load(Ordering::Acquire));

            // Ending that operation does not cancel a successor in the new episode.
            let next = Arc::new(AtomicBool::new(false));
            state.running = Some(Running {
                pin: original.pin,
                rules_hash: original.rules_hash.clone(),
                progress: None,
                base_cancelled: Some(next.clone()),
                specifiers: Vec::new(),
            });
            state.observe(live(&original));
            state.finish_running().unwrap();
            assert!(!next.load(Ordering::Acquire));
        }
    }

    #[test]
    fn publishing_keeps_the_head_and_one_other() {
        let mut state = OwnerState {
            head: Some(pin(5)),
            ..OwnerState::default()
        };
        state.publish(published(4));
        state.publish(published(5));
        state.publish(published(2));
        assert_eq!(revisions(&state), [2, 5]);
        state.publish(published(3));
        assert_eq!(revisions(&state), [3, 5]);
        state.head = Some(pin(6));
        state.publish(published(6));
        assert_eq!(revisions(&state), [6, 3]);
    }

    #[test]
    fn a_pin_behind_the_owners_head_is_passed_unless_a_page_asked_for_it() {
        let mut state = OwnerState {
            head: Some(pin(5)),
            ..OwnerState::default()
        };
        assert!(state.passed(pin(4)));
        assert!(!state.passed(pin(5)));
        // A reader can see a head before the owner does.
        assert!(!state.passed(pin(6)));
        state.older = Some(published(4).key);
        assert!(!state.passed(pin(4)));
    }

    #[test]
    fn publishing_an_older_request_ends_it() {
        let mut state = OwnerState {
            head: Some(pin(5)),
            older: Some(published(2).key),
            ..OwnerState::default()
        };
        state.publish(published(5));
        assert!(state.older.is_some());
        state.publish(published(2));
        assert!(state.older.is_none());
    }

    /// #2182: a new generation is not a passed one until the owner has read it or a later one. A
    /// request lasts until a later read finds something else, and an older read changes nothing.
    #[test]
    fn a_request_lasts_until_a_later_read_finds_something_else() {
        let old = live(&published(7).key);
        let new = live(&CoreKey {
            pin: IndexPin {
                index_generation: uuid::Uuid::from_u128(99),
                index_revision: 1,
            },
            rules_hash: None,
        });
        let read_at = |seen: &Live, read| Live {
            read,
            ..live(&seen.key)
        };
        let missing = |seen: &Live, since| ArchitectureBuilding {
            pin: seen.key.pin,
            progress: None,
            rules: CoreRules::Exactly(seen.key.rules_hash.as_deref()).into(),
            proposal: None,
            since: Some(since),
            mappings: None,
        };
        let mut state = OwnerState {
            reads: 2,
            ..OwnerState::default()
        };
        assert!(state.observe(read_at(&old, 1)));
        assert!(matches!(
            state.missing(&missing(&new, 2), None),
            Missing::Building(_)
        ));
        assert!(state.request(&missing(&new, 2), 2, |_| true).1);
        assert!(
            state.observe(read_at(&old, 2)),
            "a read from before the question's"
        );
        assert!(state.request.is_some());
        assert!(state.observe(read_at(&new, 3)));
        assert!(state.request.is_some());
        assert!(!state.observe(read_at(&old, 2)), "a late one");
        assert!(state.live.as_ref().is_some_and(|live| live.key == new.key));
        assert!(matches!(
            state.missing(&missing(&old, 1), None),
            Missing::Replaced
        ));
        assert!(state.observe(read_at(&old, 4)));
        assert!(state.request.is_none(), "replaced");

        // A question for a revision is accepted while the owner reads the next one, and another
        // call is at its deadline once that read is recorded.
        let mut next = live(&old.key);
        next.key.pin.index_revision += 1;
        state.reads = 5;
        let asked = missing(&old, 4);
        let (accepted, _) = state.request(&asked, 5, |_| true);
        assert!(matches!(accepted, Missing::Building(_)) && state.request.is_some());
        assert!(state.observe(read_at(&next, 5)));
        let (answer, _) = state.overdue(&asked, None, |_| CoreNeed::Exact, true);
        let Some(Overdue::Building(now)) = answer else {
            panic!("the newer revision is asked for");
        };
        assert_eq!(now.pin, next.key.pin);
    }

    /// The turn reads the rules file B, whose core is published, and then it is A again. A question
    /// that reads A shares an older request for it: the next turn builds A.
    #[test]
    fn a_request_shared_during_a_turn_that_read_other_rules_gets_the_next_one() {
        let a = published(8).key;
        let b = CoreKey {
            rules_hash: Some("b".into()),
            ..a.clone()
        };
        let asks = |since| ArchitectureBuilding {
            pin: a.pin,
            progress: None,
            rules: CoreRules::Exactly(None).into(),
            proposal: None,
            since: Some(since),
            mappings: None,
        };
        let mut state = OwnerState {
            published: vec![Published {
                key: b.clone(),
                ..published(8)
            }],
            ..OwnerState::default()
        };
        state.request(&asks(0), 0, |_| true);
        let turn = state.begin_turn(Instant::now()).unwrap();
        state.reads += 1;
        let mut read = live(&b);
        read.read = state.reads;
        let (shared, _) = state.request(&asks(state.reads), state.reads, |_| true);
        assert!(matches!(shared, Missing::Building(_)));
        assert!(!state.choose_head(read, None, 0, true).unwrap().build);
        state.settle_turn(turn);
        state.stepping = false;
        state.begin_turn(Instant::now()).expect("its turn");
        state.reads += 1;
        let mut read = live(&a);
        read.read = state.reads;
        assert!(state.choose_head(read, None, 0, true).unwrap().build);
    }

    /// Contention in the build of an older revision does not hold up a question for the head.
    #[test]
    fn a_failed_older_build_leaves_the_heads_question_its_turn() {
        let (older, head) = (published(7).key, live(&published(8).key));
        for current in [false, true] {
            let key = if current {
                head.key.clone()
            } else {
                older.clone()
            };
            let mut state = OwnerState::default();
            assert!(state.observe(live(&head.key)));
            state.head = Some(head.key.pin);
            state.hinted = true;
            let failure = Err(anyhow::anyhow!("storage_busy: SQLite lock contention"));
            let (built, moved) = state.end_build(&key, failure);
            assert!(!moved);
            state.settle_build(key, Vec::new(), built, moved);
            assert!(state.retry_at.is_some());
            let turn = state.begin_turn(Instant::now());
            assert_eq!(turn.is_none(), current, "only its own retry waits");
        }
    }

    /// #1877: a build that panicked and cannot be judged waits for the bound, also with a hint
    /// pending; without one, a spent budget leaves it to the next step.
    #[test]
    fn a_hint_waits_for_the_bound_after_a_panic_that_cannot_be_judged() {
        let key = published(5).key;
        for (hinted, retries, waits) in [
            (false, 0, true),
            (true, 0, true),
            (true, CONTENTION_RETRIES, true),
            (false, CONTENTION_RETRIES, false),
        ] {
            let mut state = OwnerState {
                hinted,
                retries,
                live: Some(live(&key)),
                ..OwnerState::default()
            };
            state.attempt_unread(&key);
            assert!(!state.hinted, "{hinted} {retries}");
            assert_eq!(state.retry_at.is_some(), waits, "{hinted} {retries}");
            assert_eq!(state.retries, (retries + 1).min(CONTENTION_RETRIES));
        }
    }

    #[test]
    fn asking_keeps_a_due_retry_and_only_restarts_a_spent_budget() {
        let mut state = OwnerState {
            retries: 2,
            retry_at: Some(Instant::now()),
            ..OwnerState::default()
        };
        state.ask();
        assert!(!state.hinted);
        assert_eq!(state.retries, 2);
        state.retry_at = None;
        state.ask();
        assert!(state.hinted);
        assert_eq!(state.retries, 2);
        state.retries = CONTENTION_RETRIES;
        state.ask();
        assert_eq!(state.retries, 0);
    }
}
