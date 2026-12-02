//! Published per-checkout retrieval state. Only the search-fill driver mutates it.
#[cfg(any(test, feature = "test-support"))]
use crate::search_embed::QueryBudget;
use crate::{
    model::IndexPin,
    search_embed::EmbedError,
    search_rank::{SearchCandidate, SearchCandidateKey, SearchMatrix, SearchRanking},
};
use anyhow::Result;
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex, Weak, atomic::Ordering};

pub enum HeadChange {
    Full(Arc<[SearchCandidate]>),
    Delta {
        removed_version_ids: Vec<i64>,
        added: Arc<[SearchCandidate]>,
    },
}
pub struct HeadUpdate {
    pub pin: IndexPin,
    pub declarations: usize,
    pub change: HeadChange,
}
struct Published {
    pin: IndexPin,
    model_id: String,
    epoch: u64,
    matrix: SearchMatrix,
    charge: Option<super::search_fill::MatrixCharge>,
    scratch: Option<Arc<super::search_fill::MatrixCharge>>,
}
#[derive(Default)]
struct State {
    published: Option<Published>,
    building: bool,
    stopped: bool,
    evicted: bool,
    failure: Option<HeadFailure>,
    declined: Option<(usize, String, u64)>,
    used_at: Option<std::time::Instant>,
}
enum HeadFailure {
    Store,
    Other(String),
}
impl HeadFailure {
    fn from_error(error: &anyhow::Error) -> Self {
        if error.is::<crate::search_vectors::StoreUnavailable>()
            || error.is::<crate::store::SelectedIntegrity>()
            || crate::search_vectors::is_corrupt_cache(error)
        {
            Self::Store
        } else {
            Self::Other(error.to_string())
        }
    }
    fn error(&self) -> anyhow::Error {
        match self {
            Self::Store => crate::search_vectors::StoreUnavailable.into(),
            Self::Other(message) => anyhow::anyhow!("{message}"),
        }
    }
}

/// Candidate identity bytes the owner charges while reading a head update.
/// Stored syntax IDs decode to 39 ASCII bytes; card hashes have 64.
/// Vec -> Arc temporarily keeps both identity arrays, not string clones.
fn candidate_bytes(added: usize, removed: usize) -> usize {
    added
        .saturating_mul(2 * std::mem::size_of::<SearchCandidate>() + 39 + 64)
        .saturating_add(removed.saturating_mul(std::mem::size_of::<i64>()))
        .saturating_add(2 * std::mem::size_of::<usize>())
}

/// Bytes a full build of `added` candidates must fit alone under the cap.
fn full_admission_bytes(added: usize) -> usize {
    SearchMatrix::estimated_new_build_bytes_for_counts(
        added,
        added.saturating_mul(39),
        added.saturating_mul(64),
    )
    .saturating_add(candidate_bytes(added, 0))
    .saturating_add(super::search_fill::MATRIX_FILL_SCRATCH)
}

/// The cap that admits a full build of exactly `count` candidates alone.
#[cfg(any(test, feature = "test-support"))]
pub fn full_admission_bytes_for_tests(count: usize) -> usize {
    full_admission_bytes(count)
}

pub struct HeadSlot {
    state: Mutex<State>,
    changed: Condvar,
    owner: Weak<super::search_fill::Core>,
    id: std::sync::atomic::AtomicU64,
    search: Weak<super::search::SearchService>,
    touched: std::sync::atomic::AtomicU64,
    #[cfg(any(test, feature = "test-support"))]
    before_rank: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    #[cfg(any(test, feature = "test-support"))]
    before_build: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Runs once in `settle`, before it publishes, so a test can hold the owner inside its
    /// settle transition (#1128).
    #[cfg(test)]
    on_settle: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
impl HeadSlot {
    pub(super) fn new(
        owner: Weak<super::search_fill::Core>,
        id: u64,
        search: Weak<super::search::SearchService>,
    ) -> Self {
        Self {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            owner,
            id: std::sync::atomic::AtomicU64::new(id),
            search,
            touched: std::sync::atomic::AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support"))]
            before_rank: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            before_build: Mutex::new(None),
            #[cfg(test)]
            on_settle: Mutex::new(None),
        }
    }
    /// A hint, not a query-owned job. Dropping a waiter never withdraws it.
    pub fn request(&self) {
        self.touch();
        self.rearm_request();
    }
    /// Rearm an evicted head and hint the owner, as a search request does, but
    /// without counting as use: the idle timer and LRU order are unchanged.
    /// Describe and CLI status use this (#942, owner ruling 2026-11-12).
    pub fn rearm_request(&self) {
        if let Some(owner) = self.owner.upgrade() {
            owner.request(self.id.load(Ordering::Acquire));
        }
    }
    /// The instant the idle timer counts from: the last query use or publication.
    #[cfg(any(test, feature = "test-support"))]
    pub fn last_used_for_tests(&self) -> Option<std::time::Instant> {
        self.state.lock().unwrap().used_at
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn wait_latest(&self, cancel: &AtomicBool, budget: &QueryBudget) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        loop {
            if let Some(error) = &state.failure {
                return Err(error.error());
            }
            if state.stopped {
                return Ok(());
            }
            if cancel.load(Ordering::Acquire) {
                return Err(EmbedError::Cancelled.into());
            }
            budget.check()?;
            let usable = state.published.as_ref().is_some_and(|published| {
                self.search
                    .upgrade()
                    .is_none_or(|search| published.epoch == search.cache_epoch())
            });
            if usable || !state.building {
                return Ok(());
            }
            state = self
                .changed
                .wait_timeout(state, budget.remaining())
                .unwrap()
                .0;
        }
    }
    fn touch(&self) {
        let mut state = self.state.lock().unwrap();
        state.used_at = Some(
            self.search
                .upgrade()
                .map_or_else(std::time::Instant::now, |search| search.idle_now()),
        );
        if let Some(owner) = self.owner.upgrade() {
            self.touched.store(owner.touch(), Ordering::Relaxed);
        }
    }
    pub(super) fn expire_idle(&self, now: std::time::Instant) -> Option<std::time::Duration> {
        let mut state = self.state.lock().unwrap();
        state.published.as_ref()?;
        let used_at = state.used_at?;
        let remaining = std::time::Duration::from_secs(600)
            .saturating_sub(now.saturating_duration_since(used_at));
        if remaining.is_zero() {
            state.published = None;
            state.evicted = true;
            self.changed.notify_all();
            None
        } else {
            Some(remaining)
        }
    }
    /// Waits for the owner's eviction of this head's matrix, published under
    /// this head's lock together with the release of its budget charge.
    #[cfg(test)]
    pub(super) fn wait_until_evicted_for_tests(&self) {
        let deadline = std::time::Instant::now() + crate::testing::HANG_BACKSTOP;
        let mut state = self.state.lock().unwrap();
        while state.published.is_some() || !state.evicted {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!remaining.is_zero(), "idle matrix was not evicted");
            state = self.changed.wait_timeout(state, remaining).unwrap().0;
        }
    }
    pub(super) fn last_touch(&self) -> u64 {
        self.touched.load(Ordering::Relaxed)
    }
    pub(super) fn startup_at_cap(&self) -> bool {
        self.owner
            .upgrade()
            .is_some_and(|owner| owner.startup_at_cap())
    }
    /// Readiness only; callers must still rank against their admitted exact pin.
    pub fn resident(&self) -> Result<bool> {
        self.touch();
        let search = self.search.upgrade();
        let identity = search.as_ref().map(|search| {
            (
                crate::search_embed::model_id_for_card_format(
                    crate::search_card::CardFormat::V1.as_str(),
                ),
                search.cache_epoch(),
            )
        });
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.failure {
            return Err(error.error());
        }
        Ok(state.published.as_ref().is_some_and(|p| {
            identity
                .as_ref()
                .is_none_or(|(model, epoch)| p.model_id == *model && p.epoch == *epoch)
        }))
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_before_rank_hook_for_tests(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.before_rank.lock().unwrap() = Some(hook);
    }
    /// Runs on the owner after it read a new head and before it builds that
    /// head's matrix, so a test can sample state in that window.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_before_build_hook_for_tests(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.before_build.lock().unwrap() = Some(hook);
    }
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn run_before_build_hook_for_tests(&self) {
        let hook = self.before_build.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook();
        }
    }
    #[cfg(test)]
    pub(super) fn set_settle_hook_for_tests(&self, hook: Box<dyn FnOnce() + Send>) {
        *self.on_settle.lock().unwrap() = Some(hook);
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_for_tests(&self) {
        self.clear();
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_store_fault_for_tests(&self) {
        self.finish(&Err(crate::search_vectors::StoreUnavailable.into()));
    }
    pub fn fault(&self) -> Result<()> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.failure {
            return Err(error.error());
        }
        Ok(())
    }
    /// Whether the owner has (re)build work for this head that `pin` will see,
    /// sampled once under this head's lock (#777). `building` is the owner's
    /// own flag: set by a hint or request before work, cleared when the matrix
    /// publishes or the job ends. A published matrix older than `pin` also
    /// counts: the worker hints the owner after every step that published,
    /// so this covers the window between publication and that hint.
    ///
    /// The worker hints after every step, published or not, so `building`
    /// briefly rises on heads whose next attempt is a known no-op. An evicted
    /// (dormant) head is not pending until a request rearms it. A memory
    /// decline suppresses only the same head it declined: the owner's own
    /// admission compares the head's `declarations` count at this cache
    /// epoch, so a smaller (or otherwise different) successor is still real
    /// queued work and stays pending.
    pub fn pending_for(&self, pin: IndexPin, declarations: u64) -> bool {
        let state = self.state.lock().unwrap();
        let epoch = self.search.upgrade().map(|search| search.cache_epoch());
        let declined = state.declined.as_ref().is_some_and(|(count, _, declined)| {
            *count as u64 == declarations && epoch.is_none_or(|epoch| *declined == epoch)
        });
        !state.stopped
            && !state.evicted
            && !declined
            && (state.building
                || state.published.as_ref().is_some_and(|published| {
                    published.pin.index_generation != pin.index_generation
                        || published.pin.index_revision < pin.index_revision
                }))
    }
    /// `(declarations, embedded)` of the matrix published for exactly this
    /// pin, model and cache epoch; `None` without one or after a fault.
    pub fn coverage(&self, pin: IndexPin, model_id: &str, epoch: u64) -> Option<(usize, u64)> {
        let state = self.state.lock().unwrap();
        if state.failure.is_some() {
            return None;
        }
        state
            .published
            .as_ref()
            .filter(|p| p.pin == pin && p.model_id == model_id && p.epoch == epoch)
            .map(|p| (p.matrix.active_count(), p.matrix.embedded_count()))
    }
    pub fn declarations(&self, pin: IndexPin, model_id: &str, epoch: u64) -> Result<Option<usize>> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.failure {
            return Err(error.error());
        }
        Ok(state
            .published
            .as_ref()
            .filter(|p| p.pin == pin && p.model_id == model_id && p.epoch == epoch)
            .map(|p| p.matrix.active_count()))
    }
    #[allow(clippy::too_many_arguments)] // Keep admitted pin/model/epoch and per-query policy explicit.
    pub fn rank(
        &self,
        pin: IndexPin,
        model_id: &str,
        epoch: u64,
        lexical: &[SearchCandidateKey],
        query: Option<&[i8]>,
        policy: &crate::search_rank::SearchPolicy,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<SearchRanking>> {
        self.touch();
        let search = self.search.upgrade();
        let _use = match search.as_ref() {
            Some(search) => match search.begin_head_use() {
                Some(usage) => Some(usage),
                None => return Ok(None),
            },
            None => None,
        };
        #[cfg(any(test, feature = "test-support"))]
        {
            let hook = self.before_rank.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.failure {
            return Err(error.error());
        }
        let Some(published) = state
            .published
            .as_ref()
            .filter(|p| p.pin == pin && p.model_id == model_id && p.epoch == epoch)
        else {
            return Ok(None);
        };
        let ranked =
            crate::search_rank::rank_matrix(&published.matrix, lexical, query, policy, check)?;
        drop(state);
        Ok(Some(ranked))
    }
    pub(super) fn rebind(&self, id: u64) {
        self.id.store(id, Ordering::Release);
    }
    pub(super) fn begin(&self) {
        let mut state = self.state.lock().unwrap();
        if !state.stopped {
            state.building = true;
        }
        self.changed.notify_all();
    }
    pub(super) fn finish(&self, result: &Result<()>) {
        let mut state = self.state.lock().unwrap();
        // Contention retries, and a deferral (runtime not ready) is followed by
        // the worker's hint from the step that makes it ready: both remain
        // pending owner work for this head (#777).
        state.building = result.as_ref().is_err_and(|error| {
            error.is::<crate::store::topology::StorageBusy>()
                || error.is::<crate::store::SqliteContention>()
                || error.is::<super::search_fill::SearchDeferred>()
        });
        if let Err(error) = result
            && !error.is::<crate::store::topology::StorageBusy>()
            && !error.is::<crate::store::SqliteContention>()
            && !matches!(
                error.downcast_ref::<EmbedError>(),
                Some(
                    EmbedError::Cancelled
                        | EmbedError::ModelUnavailable(_)
                        | EmbedError::Runtime(_)
                )
            )
            && !error.is::<crate::store::SearchHeadChanged>()
            && !error.is::<super::search_fill::SearchDeferred>()
            && !error.is::<super::search_fill::MemoryDeclined>()
        {
            state.failure = Some(HeadFailure::from_error(error));
        }
        self.changed.notify_all();
    }
    pub(super) fn settle(&self) {
        #[cfg(test)]
        {
            let hook = self.on_settle.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        self.state.lock().unwrap().building = false;
        self.changed.notify_all();
    }
    pub(super) fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        state.stopped = true;
        state.building = false;
        state.published = None;
        self.changed.notify_all();
    }
    pub(super) fn clear(&self) {
        let mut state = self.state.lock().unwrap();
        state.published = None;
        state.evicted = true;
        self.changed.notify_all();
    }
    /// Clears eviction; returns whether this call rearmed an evicted head.
    pub(super) fn rearm(&self) -> bool {
        std::mem::take(&mut self.state.lock().unwrap().evicted)
    }
    pub(super) fn fill_scratch(&self) -> Option<Arc<super::search_fill::MatrixCharge>> {
        self.state
            .lock()
            .unwrap()
            .published
            .as_ref()
            .and_then(|p| p.scratch.clone())
    }
    pub(super) fn can_retry_cold(&self) -> bool {
        let state = self.state.lock().unwrap();
        !state.stopped && state.declined.is_none()
    }
    pub(super) fn discard_for_cold(&self) {
        self.state.lock().unwrap().published = None;
    }
    pub(super) fn dormant(&self) -> bool {
        self.state.lock().unwrap().evicted
    }
    pub(super) fn needs_build(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.failure.is_some()
            || (state.declined.as_ref().is_none_or(|(_, _, epoch)| {
                self.search
                    .upgrade()
                    .is_some_and(|search| *epoch != search.cache_epoch())
            }) && state.published.as_ref().is_none_or(|published| {
                self.search
                    .upgrade()
                    .is_some_and(|search| published.epoch != search.cache_epoch())
            }))
    }
    pub(super) fn reserve_candidates(
        &self,
        added: usize,
        removed: usize,
        full: bool,
        model_id: &str,
        epoch: u64,
        startup: bool,
    ) -> Result<Option<super::search_fill::MatrixCharge>> {
        let Some(owner) = self.owner.upgrade() else {
            return Ok(None);
        };
        if full
            && self
                .state
                .lock()
                .unwrap()
                .declined
                .as_ref()
                .is_some_and(|(count, model, cache)| {
                    *count == added && model == model_id && *cache == epoch
                })
        {
            return Err(super::search_fill::MemoryDeclined.into());
        }
        let bytes = candidate_bytes(added, removed);
        if full && !owner.can_fit_alone(full_admission_bytes(added)) {
            let mut state = self.state.lock().unwrap();
            state.declined = Some((added, model_id.to_owned(), epoch));
            state.published = None;
            state.building = false;
            self.changed.notify_all();
            return Err(super::search_fill::MemoryDeclined.into());
        }
        let id = self.id.load(Ordering::Acquire);
        owner
            .reserve(id, bytes, startup)
            .or_else(|| {
                if full && !startup && owner.can_fit_alone(bytes) {
                    self.state.lock().unwrap().published = None;
                    owner.reserve(id, bytes, false)
                } else {
                    None
                }
            })
            .map(Some)
            .ok_or_else(|| super::search_fill::MemoryDeclined.into())
    }
    #[cfg(test)]
    pub(super) fn storage_bytes(&self) -> usize {
        self.state
            .lock()
            .unwrap()
            .published
            .as_ref()
            .map_or(0, |p| p.matrix.storage_bytes())
    }
    pub(super) fn previous(&self, model_id: &str, epoch: u64) -> Option<IndexPin> {
        self.state
            .lock()
            .unwrap()
            .published
            .as_ref()
            .filter(|p| p.model_id == model_id && p.epoch == epoch)
            .map(|p| p.pin)
    }
    #[cfg(test)]
    pub(super) fn build(
        &self,
        update: HeadUpdate,
        model_id: &str,
        epoch: u64,
        snapshot: Option<&crate::search_vectors::VectorSnapshot<'_>>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        self.build_mode(update, model_id, epoch, snapshot, false, check)
    }
    pub(super) fn build_mode(
        &self,
        update: HeadUpdate,
        model_id: &str,
        epoch: u64,
        snapshot: Option<&crate::search_vectors::VectorSnapshot<'_>>,
        startup: bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        check()?;
        let estimate = {
            let state = self.state.lock().unwrap();
            if state.stopped {
                return Err(EmbedError::Cancelled.into());
            }
            if state
                .declined
                .as_ref()
                .is_some_and(|(count, model, cache)| {
                    *count == update.declarations && model == model_id && *cache == epoch
                })
            {
                return Err(super::search_fill::MemoryDeclined.into());
            }
            match &update.change {
                HeadChange::Full(cards) => {
                    SearchMatrix::estimated_new_build_bytes_for_counts(cards.len(), 0, 0)
                        .saturating_add(super::search_fill::MATRIX_FILL_SCRATCH)
                }
                HeadChange::Delta {
                    removed_version_ids,
                    added,
                } => {
                    let old = state
                        .published
                        .as_ref()
                        .ok_or(crate::store::SearchHeadChanged)?;
                    old.matrix
                        .estimated_delta_candidate_bytes(removed_version_ids, added)
                }
            }
        };
        let mut charge = if let Some(owner) = self.owner.upgrade() {
            let id = self.id.load(Ordering::Acquire);
            let reservation = owner.reserve(id, estimate, startup).or_else(|| {
                if !startup
                    && owner.can_fit_alone(estimate)
                    && matches!(&update.change, HeadChange::Full(_))
                {
                    // A cold replacement may discard the old head before it
                    // allocates the successor, but never stops accounting it
                    // while both allocations physically exist.
                    self.state.lock().unwrap().published = None;
                    owner.reserve(id, estimate, false)
                } else {
                    None
                }
            });
            match reservation {
                Some(charge) => Some(charge),
                None => {
                    let mut state = self.state.lock().unwrap();
                    state.published = None;
                    if matches!(&update.change, HeadChange::Full(_))
                        && !owner.can_fit_alone(estimate)
                    {
                        state.declined = Some((update.declarations, model_id.to_owned(), epoch));
                    }
                    state.building = false;
                    self.changed.notify_all();
                    return Err(super::search_fill::MemoryDeclined.into());
                }
            }
        } else {
            None
        };
        let mut retained_scratch = None;
        let matrix = match update.change {
            HeadChange::Full(cards) => {
                SearchMatrix::from_snapshot(cards, snapshot, model_id, check)?
            }
            HeadChange::Delta {
                removed_version_ids,
                added,
            } => {
                let mut prepared = Vec::with_capacity(added.len());
                for card in added.iter() {
                    check()?;
                    let vector = snapshot
                        .map(|s| s.get(model_id, &card.card_hash))
                        .transpose()?
                        .flatten();
                    prepared.push((card.clone(), vector));
                }
                let mut published = self
                    .state
                    .lock()
                    .unwrap()
                    .published
                    .take()
                    .ok_or(crate::store::SearchHeadChanged)?;
                if let (Some(charge), Some(old)) = (&mut charge, published.charge.take()) {
                    charge.absorb(old);
                }
                retained_scratch = published.scratch.take();
                published
                    .matrix
                    .apply_delta(&removed_version_ids, prepared, check)?;
                published
                    .matrix
                    .refresh_missing(snapshot, model_id, check)?;
                published.matrix
            }
        };
        anyhow::ensure!(
            matrix.active_count() == update.declarations,
            crate::store::SelectedIntegrity("store_unavailable: matrix head count mismatch".into())
        );
        check()?;
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return Err(EmbedError::Cancelled.into());
        }
        let new_scratch = if retained_scratch.is_some() {
            0
        } else {
            super::search_fill::MATRIX_FILL_SCRATCH
        };
        if let Some(charge) = &mut charge {
            charge.shrink(matrix.storage_bytes().saturating_add(new_scratch))?;
        }
        let scratch = retained_scratch.or_else(|| {
            charge
                .as_mut()
                .map(|charge| Arc::new(charge.split(super::search_fill::MATRIX_FILL_SCRATCH)))
        });
        state.declined = None;
        state.used_at = Some(
            self.search
                .upgrade()
                .map_or_else(std::time::Instant::now, |search| search.idle_now()),
        );
        state.published = Some(Published {
            pin: update.pin,
            model_id: model_id.to_owned(),
            epoch,
            matrix,
            charge,
            scratch,
        });
        state.failure = None;
        // Matrix coverage is published independently from later document fill.
        state.building = false;
        self.changed.notify_all();
        Ok(())
    }
    pub(super) fn committed(
        &self,
        model_id: &str,
        epoch: u64,
        vectors: &[(String, Vec<i8>)],
    ) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if let Some(published) = state.published.as_mut() {
            if published.model_id == model_id && published.epoch == epoch {
                published.matrix.update_vectors(vectors, &mut || Ok(()))?;
                if let Some(charge) = &mut published.charge {
                    charge.shrink(published.matrix.storage_bytes())?;
                }
            } else {
                state.published = None;
            }
        }
        self.changed.notify_all();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search_rank::{SearchCandidate, SearchCandidateKey};
    use std::time::{Duration, Instant};
    fn pin(revision: u64) -> IndexPin {
        IndexPin {
            index_generation: uuid::Uuid::nil(),
            index_revision: revision,
        }
    }
    fn slot() -> HeadSlot {
        HeadSlot::new(Weak::new(), 1, Weak::new())
    }
    fn update(revision: u64) -> HeadUpdate {
        HeadUpdate {
            pin: pin(revision),
            declarations: 1,
            change: HeadChange::Full(
                vec![SearchCandidate {
                    key: SearchCandidateKey {
                        version_id: 1,
                        syntax_id: "sid:v1:00000000000000000000000000000001".into(),
                    },
                    card_hash: "a".repeat(64),
                    role: crate::native_evidence::DeclarationRole::Production,
                }]
                .into(),
            ),
        }
    }
    #[test]
    fn resident_idle_deadline_is_per_head_and_refreshes_on_use() {
        let first = slot();
        let second = slot();
        first
            .build(update(1), "model", 1, None, &mut || Ok(()))
            .unwrap();
        second
            .build(update(1), "model", 1, None, &mut || Ok(()))
            .unwrap();
        let now = std::time::Instant::now();
        first.state.lock().unwrap().used_at = Some(now - Duration::from_secs(600));
        second.state.lock().unwrap().used_at = Some(now - Duration::from_secs(599));
        assert_eq!(first.expire_idle(now), None);
        assert_eq!(first.declarations(pin(1), "model", 1).unwrap(), None);
        assert_eq!(second.expire_idle(now), Some(Duration::from_secs(1)));
        second.touch();
        assert!(second.expire_idle(now + Duration::from_secs(2)).is_some());
        assert_eq!(second.declarations(pin(1), "model", 1).unwrap(), Some(1));
    }
    #[test]
    fn budget_fallback_does_not_stop_background_publication() {
        let head = slot();
        head.begin();
        let now = Instant::now();
        let budget = QueryBudget::new(now, Arc::new(move || now));
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            head.wait_latest(&cancel, &budget)
                .unwrap_err()
                .downcast_ref::<EmbedError>(),
            Some(EmbedError::BudgetExceeded)
        ));
        assert!(!cancel.load(Ordering::Acquire));
        head.build(update(1), "model", 1, None, &mut || Ok(()))
            .unwrap();
        assert_eq!(head.declarations(pin(1), "model", 1).unwrap(), Some(1));
        let later = QueryBudget::new(now + Duration::from_secs(3), Arc::new(move || now));
        head.wait_latest(&cancel, &later).unwrap();
    }
    #[test]
    fn publication_requires_exact_pin_model_and_epoch() {
        let head = slot();
        head.build(update(1), "model", 2, None, &mut || Ok(()))
            .unwrap();
        assert_eq!(head.declarations(pin(2), "model", 2).unwrap(), None);
        assert_eq!(head.declarations(pin(1), "other", 2).unwrap(), None);
        assert_eq!(head.declarations(pin(1), "model", 3).unwrap(), None);
        head.clear();
        assert_eq!(head.declarations(pin(1), "model", 2).unwrap(), None);
    }
    #[test]
    fn pending_is_the_owner_flag_or_a_matrix_older_than_the_admitted_pin() {
        let head = slot();
        assert!(!head.pending_for(pin(1), 1));
        // A hint marks the head before the owner reads or builds anything.
        head.begin();
        assert!(head.pending_for(pin(1), 1));
        head.build(update(1), "model", 2, None, &mut || Ok(()))
            .unwrap();
        assert_eq!(head.coverage(pin(1), "model", 2), Some((1, 0)));
        assert_eq!(head.coverage(pin(2), "model", 2), None);
        // Publication cleared the flag: current for its own pin, but a newer
        // admitted pin is pending until its hint and build arrive.
        assert!(!head.pending_for(pin(1), 1));
        assert!(head.pending_for(pin(2), 1));
        let other = IndexPin {
            index_generation: uuid::Uuid::from_u128(1),
            index_revision: 1,
        };
        assert!(head.pending_for(other, 1));
        // A matrix newer than the admitted pin is a head race, not pending.
        head.build(update(3), "model", 2, None, &mut || Ok(()))
            .unwrap();
        assert!(!head.pending_for(pin(2), 1));
        // A deferral keeps the owner's work pending; an ordinary end clears it.
        head.begin();
        head.finish(&Err(super::super::search_fill::SearchDeferred.into()));
        assert!(head.pending_for(pin(3), 1));
        head.finish(&Ok(()));
        assert!(!head.pending_for(pin(3), 1));
        // A hint on an evicted head is a known no-op until a request rearms it.
        head.clear();
        head.begin();
        assert!(!head.pending_for(pin(3), 1));
        head.rearm();
        assert!(head.pending_for(pin(3), 1));
        // Likewise for a head the memory policy declined at this epoch.
        head.state.lock().unwrap().declined = Some((1, "model".into(), 2));
        assert!(!head.pending_for(pin(3), 1));
        // A different (e.g. smaller) successor head is admissible again: the
        // decline of the old head must not hide its queued build.
        head.state.lock().unwrap().declined = Some((2, "model".into(), 2));
        assert!(head.pending_for(pin(4), 1));
        head.state.lock().unwrap().declined = None;
        head.stop();
        assert!(!head.pending_for(pin(4), 1));
    }
    #[test]
    fn observed_store_fault_wins_over_budget_and_old_matrix() {
        let head = slot();
        head.build(update(1), "model", 1, None, &mut || Ok(()))
            .unwrap();
        head.finish(&Err(crate::search_vectors::StoreUnavailable.into()));
        let now = Instant::now();
        let budget = QueryBudget::new(now, Arc::new(move || now));
        assert!(
            head.wait_latest(&AtomicBool::new(false), &budget)
                .unwrap_err()
                .is::<crate::search_vectors::StoreUnavailable>()
        );
        assert!(
            head.declarations(pin(1), "model", 1)
                .unwrap_err()
                .is::<crate::search_vectors::StoreUnavailable>()
        );
        head.build(update(2), "model", 1, None, &mut || Ok(()))
            .unwrap();
        assert_eq!(head.declarations(pin(2), "model", 1).unwrap(), Some(1));
    }
    #[test]
    fn stopped_slot_cannot_publish_or_retain_matrix() {
        let head = slot();
        head.stop();
        assert!(
            head.build(update(1), "model", 1, None, &mut || Ok(()))
                .is_err()
        );
        assert_eq!(head.declarations(pin(1), "model", 1).unwrap(), None);
    }
    #[test]
    fn delta_and_committed_fill_publish_one_head() {
        let head = slot();
        head.build(update(1), "model", 1, None, &mut || Ok(()))
            .unwrap();
        head.committed(
            "model",
            1,
            &[("a".repeat(64), vec![1; crate::search_embed::DIMENSIONS])],
        )
        .unwrap();
        let first = head
            .rank(
                pin(1),
                "model",
                1,
                &[],
                Some(&vec![1; crate::search_embed::DIMENSIONS]),
                &crate::search_rank::SearchPolicy::default(),
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(first.embedded, 1);
        let added = SearchCandidate {
            key: SearchCandidateKey {
                version_id: 2,
                syntax_id: "sid:v1:00000000000000000000000000000002".into(),
            },
            card_hash: "b".repeat(64),
            role: crate::native_evidence::DeclarationRole::Production,
        };
        head.begin();
        head.build(
            HeadUpdate {
                pin: pin(2),
                declarations: 1,
                change: HeadChange::Delta {
                    removed_version_ids: vec![1],
                    added: vec![added].into(),
                },
            },
            "model",
            1,
            None,
            &mut || Ok(()),
        )
        .unwrap();
        assert!(
            head.rank(
                pin(1),
                "model",
                1,
                &[],
                None,
                &crate::search_rank::SearchPolicy::default(),
                &mut || Ok(())
            )
            .unwrap()
            .is_none()
        );
        // An old hash arriving after deletion cannot fill a reused slot.
        head.committed(
            "model",
            1,
            &[("a".repeat(64), vec![1; crate::search_embed::DIMENSIONS])],
        )
        .unwrap();
        assert_eq!(
            head.rank(
                pin(2),
                "model",
                1,
                &[],
                None,
                &crate::search_rank::SearchPolicy::default(),
                &mut || Ok(())
            )
            .unwrap()
            .unwrap()
            .embedded,
            0
        );
        head.committed(
            "model",
            1,
            &[("b".repeat(64), vec![1; crate::search_embed::DIMENSIONS])],
        )
        .unwrap();
        assert_eq!(
            head.rank(
                pin(2),
                "model",
                1,
                &[],
                None,
                &crate::search_rank::SearchPolicy::default(),
                &mut || Ok(())
            )
            .unwrap()
            .unwrap()
            .embedded,
            1
        );
    }
    #[test]
    fn cancelled_waiter_does_not_cancel_another_waiter_or_build() {
        let head = slot();
        head.begin();
        let now = Instant::now();
        let budget = QueryBudget::new(now + Duration::from_secs(3), Arc::new(move || now));
        assert!(
            head.wait_latest(&AtomicBool::new(true), &budget)
                .unwrap_err()
                .is::<EmbedError>()
        );
        head.build(update(1), "model", 1, None, &mut || Ok(()))
            .unwrap();
        head.wait_latest(&AtomicBool::new(false), &budget).unwrap();
    }
}
