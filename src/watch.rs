//! Advisory, bounded filesystem signals for the verified leader's native work stream.
//! A signal never proves a snapshot: the leader must capture and verify before clearing it.
mod unindexed;

use unindexed::Filter;
pub(crate) use unindexed::{ChangeKind, Unindexed};

use notify::{
    Config, Event, EventKind, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher,
    event::{AccessKind, AccessMode, MetadataKind, ModifyKind},
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

pub use crate::model::{WatcherDegradedReason, WatcherWitness};

const MAX_DIRTY_PATHS: usize = 256;
const QUIET: Duration = Duration::from_millis(75);
const MAX_WAIT: Duration = Duration::from_millis(250);

/// Watcher health shared by every watcher one owner creates, read without a
/// lock. Each watcher reports under its own epoch, so a callback from a
/// replaced watcher can never mark the current one degraded (#138 item 22).
#[derive(Default)]
pub struct WatcherHealth {
    /// `epoch << EPOCH_SHIFT | reason << 2 | native << 1 | degraded`: the
    /// epoch check and the health update are one compare-and-swap, so a
    /// report from a replaced watcher can never land after a new epoch began.
    /// `reason` is the first degradation's [`WatcherDegradedReason`] code.
    state: AtomicU64,
    /// Transitions to degraded, across all epochs. Counted before the
    /// transition is published, so a reader that sees the transition (or any
    /// later state) also sees its count; a count whose transition then loses
    /// to a new epoch only over-reports.
    degradations: AtomicU64,
    #[cfg(test)]
    after_load: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

const EPOCH_SHIFT: u32 = 5;
const REASON_MASK: u64 = 0b111 << 2;

impl std::fmt::Debug for WatcherHealth {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WatcherHealth")
            .field("degraded", &self.degraded())
            .finish()
    }
}

impl WatcherHealth {
    pub fn degraded(&self) -> bool {
        self.state.load(Ordering::Acquire) & 1 == 1
    }

    /// The reason `epoch`'s watcher was reported degraded, if it was and no
    /// later epoch has begun. A report is published before its error frame
    /// enters bounded ingress, so the owner reads its decision here even
    /// when that frame overflowed.
    fn degraded_in(&self, epoch: u64) -> Option<WatcherDegradedReason> {
        let state = self.state.load(Ordering::Acquire);
        (state >> EPOCH_SHIFT == epoch && state & 1 == 1).then(|| {
            WatcherDegradedReason::from_code((state & REASON_MASK) >> 2)
                .unwrap_or(WatcherDegradedReason::Runtime)
        })
    }

    /// The state, then the count: every state change is a release
    /// read-modify-write, so the count of any transition visible in the state
    /// is visible too.
    pub fn witness(&self) -> WatcherWitness {
        let state = self.state.load(Ordering::Acquire);
        WatcherWitness {
            epoch: state >> EPOCH_SHIFT,
            native: state & 2 != 0,
            degraded: state & 1 != 0,
            degradations: self.degradations.load(Ordering::Acquire),
            degraded_reason: WatcherDegradedReason::from_code((state & REASON_MASK) >> 2),
        }
    }

    /// Start a new watcher's epoch, healthy and not yet native; reports from
    /// earlier watchers are ignored from here on.
    fn begin_epoch(&self) -> u64 {
        let mut current = self.state.load(Ordering::Acquire);
        loop {
            let epoch = (current >> EPOCH_SHIFT) + 1;
            match self.state.compare_exchange_weak(
                current,
                epoch << EPOCH_SHIFT,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return epoch,
                Err(actual) => current = actual,
            }
        }
    }

    /// Apply `update` as of `epoch`; ignored once a later epoch has begun.
    /// A transition to degraded is counted first.
    fn set(&self, epoch: u64, update: impl Fn(u64) -> u64) {
        let mut current = self.state.load(Ordering::Acquire);
        #[cfg(test)]
        {
            let hook = self.after_load.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let mut counted = false;
        while current >> EPOCH_SHIFT == epoch && update(current) != current {
            let next = update(current);
            if next & 1 == 1 && current & 1 == 0 && !counted {
                self.degradations.fetch_add(1, Ordering::AcqRel);
                counted = true;
            }
            match self.state.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(actual) => current = actual,
            }
        }
    }

    /// Report the watcher of `epoch` degraded for `reason`. Degradation, and
    /// its first reason, are sticky for the epoch.
    fn degrade(&self, epoch: u64, reason: WatcherDegradedReason) {
        self.set(epoch, |state| {
            if state & 1 == 1 {
                state
            } else {
                state | 1 | reason.code() << 2
            }
        });
    }

    /// What setup found, published after the callback is installed. The epoch
    /// began healthy and setup only adds to it, so an error the callback
    /// already published is never cleared.
    fn publish_setup(&self, epoch: u64, native: bool, degraded: Option<WatcherDegradedReason>) {
        if native {
            self.set(epoch, |state| state | 2);
        }
        if let Some(reason) = degraded {
            self.degrade(epoch, reason);
        }
    }

    /// The owner dropped its watcher: healthy until a new one reports.
    pub fn reset(&self) {
        self.begin_epoch();
    }
}

/// Wakes the checkout worker. Called after ingress records its generation, or for a rules file
/// change, whose durable condition is the file on disk (#1865). A wake can coalesce but never
/// carries state the worker would not re-read.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// A generation can be cleared only after the corresponding capture was verified and published.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirtyBatch {
    pub generation: u64,
    pub full: bool,
    pub paths: BTreeSet<PathBuf>,
}

/// What first raised the generation during an indexing attempt.
enum StoppedBy {
    Change(Event),
    WatcherError,
    LostEvents,
}

struct Signal {
    event: notify::Result<Event>,
    generation: u64,
    received_at: Instant,
}

/// What ingress does with an event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Ingress {
    Drop,
    /// Wake the worker, with no capture intent: capture never reads a rules file, and the
    /// worker compares the checkout's rules after every step (#1865).
    Wake,
    /// Queue the event as capture intent, and wake the worker.
    Capture,
}

/// Classify an event. This may read file metadata, so a callback runs it before taking its
/// liveness lock.
fn classify(event: &notify::Result<Event>, root: &Path, executable: Option<&Path>) -> Ingress {
    if relevant(event, root, executable) {
        Ingress::Capture
    } else if event.as_ref().is_ok_and(|event| changes_rules(event, root)) {
        Ingress::Wake
    } else {
        Ingress::Drop
    }
}

/// Whether an event that capture drops may have changed a rules file: the root's, or that of a
/// nested app, whose root is any directory capture descends into (#1569). A `.trellis`
/// directory that appears, created or renamed, counts too, since the files in it may not be
/// reported.
fn changes_rules(event: &Event, root: &Path) -> bool {
    !read_only(event.kind)
        && event.paths.iter().any(|path| {
            let relative = path.strip_prefix(root).unwrap_or(path);
            let dir = if relative.ends_with(crate::rules::RULES_PATH) {
                relative.parent()
            } else if matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))
            ) && relative.ends_with(".trellis")
            {
                Some(relative)
            } else {
                None
            };
            dir.is_some_and(|dir| {
                !dir.ancestors()
                    .skip(1)
                    .any(crate::capture::excluded_directory)
            })
        })
}

/// Whether an event can affect the checkout. This may read file metadata, so
/// a callback runs it before taking its liveness lock. A rescan or a change
/// to the root is never filtered by kind or path (#1387).
fn relevant(event: &notify::Result<Event>, root: &Path, executable: Option<&Path>) -> bool {
    match event {
        Ok(event) => {
            whole_checkout(event, root)
                || !(read_only(event.kind) || certainly_excluded(event, root, executable))
        }
        Err(error) => !error_excluded(error, root, executable),
    }
}

/// notify's `info` on a FSEvents root-change event: a rename, move or
/// delete of the watched root or one of its ancestors (notify 9).
const ROOT_CHANGED: &str = "root changed";

/// Whether `event` needs a full inventory at once, whatever its paths: a
/// rescan (notify 9 can send one with no path, or at an ancestor of the
/// root), an event naming no path or no kind, or a removal or rename of the
/// root or an ancestor (FSEvents' `root changed`, inotify's own-root
/// events). The worker's next step then checks the root, and a lost root
/// becomes `root_changed` (#1387). Checked before any path filtering.
fn whole_checkout(event: &Event, root: &Path) -> bool {
    event.need_rescan()
        || event.paths.is_empty()
        || matches!(event.kind, EventKind::Any | EventKind::Other)
        || event.info() == Some(ROOT_CHANGED)
        || (matches!(
            event.kind,
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
        ) && event
            .paths
            .iter()
            .any(|path| path.is_absolute() && root.starts_with(path)))
}

/// A watcher error that names only paths inside subtrees capture always
/// excludes: notify 9 reports each directory a recursive walk could not
/// watch, and losing coverage there loses nothing. Reaching the watch limit
/// stops the rest of the walk, so it always counts (#1387).
fn error_excluded(error: &notify::Error, root: &Path, executable: Option<&Path>) -> bool {
    if matches!(error.kind, notify::ErrorKind::MaxFilesWatch) || error.paths.is_empty() {
        return false;
    }
    let event = error.paths.iter().fold(
        Event::new(EventKind::Create(notify::event::CreateKind::Any)),
        |event, path| event.add_path(path.clone()),
    );
    certainly_excluded(&event, root, executable)
}

/// The degraded reason a watcher error reports.
fn error_reason(error: &notify::Error) -> WatcherDegradedReason {
    if matches!(error.kind, notify::ErrorKind::MaxFilesWatch) {
        WatcherDegradedReason::WatchLimit
    } else {
        WatcherDegradedReason::Runtime
    }
}

/// The degraded reason a failed native registration reports. Past the OS
/// watch limit notify fails with `MaxFilesWatch`: on macOS, notify 9's
/// FSEvents stream-root budget of a twelfth of the soft `RLIMIT_NOFILE`. On
/// macOS FSEvents can refuse the stream first, at about a thirteenth, which
/// notify reports as `WatchStartFailed`; that is the same limit (#1387).
fn setup_reason(error: &notify::Error) -> WatcherDegradedReason {
    if matches!(
        error.kind,
        notify::ErrorKind::MaxFilesWatch | notify::ErrorKind::WatchStartFailed
    ) {
        WatcherDegradedReason::WatchLimit
    } else {
        WatcherDegradedReason::Registration
    }
}

/// Report a watcher's degradation with its reason in the `watch_degraded`
/// marker. The status witness carries the same reason.
fn report_degraded(root: &Path, reason: WatcherDegradedReason) {
    if crate::diagnostic_markers::diagnostics_enabled() {
        crate::diagnostic_markers::diagnostic_marker(
            "-",
            "watch_degraded",
            &format!("reason={reason:?} root={}", root.display()),
        );
    }
}

/// The optional `watch_event` marker detail for one native callback (#1355):
/// the event kind, any notify flag (such as a rescan), whether it was
/// accepted, how long classification took, and the first path of how many.
fn event_detail(event: &notify::Result<Event>, relevant: bool, classify: Duration) -> String {
    let classify_us = classify.as_micros();
    match event {
        Ok(event) => format!(
            "kind={:?} flag={:?} relevant={relevant} classify_us={classify_us} paths={} path={}",
            event.kind,
            event.flag(),
            event.paths.len(),
            event
                .paths
                .first()
                .map_or_else(String::new, |path| path.display().to_string()),
        ),
        Err(error) => {
            format!("kind=error relevant={relevant} classify_us={classify_us} error={error}")
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Test-only: run once on this thread, between an event's new generation and its place in
    /// the queue.
    static PAUSE_ACCEPT: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}

/// Accept an event: bump the generation, queue it, wake the worker. Only short,
/// non-blocking steps, so a callback may do this under its liveness lock. That lock is held
/// here, so [`WatchSignals::drain`] never sees one of these steps without the others.
fn accept(
    sender: &SyncSender<Signal>,
    generation: &AtomicU64,
    overflow: &AtomicBool,
    waker: &std::sync::OnceLock<Waker>,
    filter: &Filter,
    event: notify::Result<Event>,
) {
    let generation = generation.fetch_add(1, Ordering::SeqCst) + 1;
    #[cfg(test)]
    if let Some(pause) = PAUSE_ACCEPT.take() {
        pause();
    }
    if sender
        .try_send(Signal {
            event,
            generation,
            received_at: Instant::now(),
        })
        .is_err()
    {
        overflow.store(true, Ordering::SeqCst);
        filter.set(None);
    }
    wake(waker);
}

fn wake(waker: &std::sync::OnceLock<Waker>) {
    if let Some(wake) = waker.get() {
        wake();
    }
}

/// Discard only paths inside a subtree capture always excludes. An unclassified
/// vanished endpoint, symlink ancestor or running executable is uncertain
/// and must retain its full inventory intent. A mixed rename is never discarded.
///
/// A vanished descendant is certain below a still-existing real directory
/// excluded by capture's layout policy, reached without a symlink. That policy
/// is independent of ignore-file rules, including negations and nested rules.
/// Its Java source-layout exception is shared rather than approximated here.
/// The excluded directory's own disappearance stays uncertain. A rename must
/// name both endpoints, and ignore-policy inputs always retain inventory intent.
fn certainly_excluded(event: &Event, root: &Path, executable: Option<&Path>) -> bool {
    if event.paths.is_empty() || matches!(event.kind, EventKind::Any | EventKind::Other) {
        return false;
    }
    let Some(executable) = executable else {
        return false;
    };
    let Ok(canonical_executable) = fs::canonicalize(executable) else {
        return false;
    };
    // A rename's other end is known only when the event names both.
    let ends_known =
        !matches!(event.kind, EventKind::Modify(ModifyKind::Name(_))) || event.paths.len() == 2;
    if !ends_known {
        return false;
    }
    event.paths.iter().all(|path| {
        let absolute = if path.is_absolute() {
            path.clone()
        } else {
            root.join(path)
        };
        if executable == absolute {
            return false;
        }
        // A path that no longer resolves is not the running executable: that
        // one resolved above.
        let resolved = fs::canonicalize(&absolute).ok();
        if resolved.as_ref() == Some(&canonical_executable) {
            return false;
        }
        let Ok(relative) = absolute.strip_prefix(root) else {
            return false;
        };
        if relevant_input(relative)
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return false;
        }
        let mut current = root.to_path_buf();
        let mut excluded = false;
        // Inside an existing real directory that capture never descends into.
        let mut below_excluded = false;
        for component in relative.components() {
            let Component::Normal(part) = component else {
                return false;
            };
            current.push(part);
            let meta = match fs::symlink_metadata(&current) {
                Ok(meta) => meta,
                // No need to stat the remainder of a vanished output subtree.
                Err(error) => {
                    return below_excluded && error.kind() == std::io::ErrorKind::NotFound;
                }
            };
            if meta.file_type().is_symlink() {
                return false;
            }
            if crate::capture::excluded_directory(current.strip_prefix(root).unwrap()) {
                excluded = true;
                below_excluded |= meta.file_type().is_dir();
            }
        }
        excluded && (resolved.is_some() || below_excluded)
    })
}

fn read_only(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime))
            | EventKind::Access(AccessKind::Read)
            | EventKind::Access(AccessKind::Open(
                AccessMode::Read | AccessMode::Any | AccessMode::Execute
            ))
            | EventKind::Access(AccessKind::Close(AccessMode::Read | AccessMode::Execute))
    )
}

/// One per active checkout, plus 4 for replacement and stuck teardown.
pub const MAX_NATIVE_WATCHERS: usize = crate::model::MAX_ACTIVE_CHECKOUTS + 4;

/// The soft open-file limit the daemon asks for at startup (#1387). notify 9's
/// macOS FSEvents backend allows a twelfth of the soft `RLIMIT_NOFILE` in
/// stream roots per process, one per native watcher. At the 256 a
/// launchd-started parent passes on, that is 21: below the native-watcher
/// budget, before counting the producer pickup watches. 8192 allows 682.
pub const OPEN_FILE_TARGET: libc::rlim_t = 8192;

/// Raise the soft `RLIMIT_NOFILE` to [`OPEN_FILE_TARGET`], never above the
/// hard limit and never lowering it, and return the soft limit in effect. If
/// the OS refuses, the old limit stays: a watch past it fails with
/// `MaxFilesWatch`, and that checkout runs degraded for `watchLimit`.
pub fn raise_open_file_limit() -> Option<libc::rlim_t> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit writes only the rlimit it is given.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return None;
    }
    let target = OPEN_FILE_TARGET.min(limit.rlim_max);
    let raised = libc::rlimit {
        rlim_cur: target,
        rlim_max: limit.rlim_max,
    };
    // SAFETY: setrlimit reads only the rlimit it is given.
    let soft = if limit.rlim_cur < target
        && unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) } == 0
    {
        target
    } else {
        limit.rlim_cur
    };
    crate::diagnostic_markers::diagnostic_marker(
        "-",
        "open_file_limit",
        &format!("inherited={} soft={soft}", limit.rlim_cur),
    );
    Some(soft)
}

/// The native-watcher budget (Decision 0009 §§2, 5, as amended 2026-10-15).
/// A slot is reserved before a native watcher is created and freed only when
/// its teardown returns, so a native stop that is lost (notify's macOS
/// FSEvents stop can never return) strands at most the watchers that hold
/// slots. At the limit no new native watcher is created: the checkout reports
/// degraded health and relies on periodic inventory. The daemon uses one
/// process-wide budget; a test uses its own.
pub struct NativeBudget {
    limit: usize,
    /// Native watchers holding a slot: active, or released and tearing down.
    held: AtomicUsize,
    /// Released watchers whose native teardown has not finished.
    stranded: AtomicUsize,
    /// Test-only: reapers wait on this before they drop, to stand in for a
    /// lost stop.
    #[cfg(test)]
    hold_reapers: std::sync::Mutex<Option<ReaperGate>>,
}

impl NativeBudget {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            held: AtomicUsize::new(0),
            stranded: AtomicUsize::new(0),
            #[cfg(test)]
            hold_reapers: std::sync::Mutex::new(None),
        }
    }

    /// The daemon's process-wide budget.
    fn global() -> Arc<Self> {
        static GLOBAL: std::sync::OnceLock<Arc<NativeBudget>> = std::sync::OnceLock::new();
        Arc::clone(GLOBAL.get_or_init(|| Arc::new(NativeBudget::new(MAX_NATIVE_WATCHERS))))
    }

    /// Reserve a slot, if the budget allows one.
    fn reserve(&self) -> bool {
        let mut held = self.held.load(Ordering::Acquire);
        while held < self.limit {
            match self.held.compare_exchange_weak(
                held,
                held + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(current) => held = current,
            }
        }
        false
    }

    fn free(&self) {
        self.held.fetch_sub(1, Ordering::AcqRel);
    }

    /// Native watchers holding a slot: active, or released and tearing down.
    pub fn held(&self) -> usize {
        self.held.load(Ordering::Acquire)
    }

    /// Released watchers whose native teardown has not finished.
    pub fn stranded(&self) -> usize {
        self.stranded.load(Ordering::Acquire)
    }
}

/// Test-only gate a reaper waits on before it drops its watcher.
#[cfg(test)]
type ReaperGate = Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>;

/// A one-shot test hook.
#[cfg(test)]
type TestHook = Arc<std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// Create the native watcher of a checkout. notify's defaults suit neither the walk nor
/// the queue here (#1944). They follow symbolic links, which capture never does (#1601):
/// where packages link to each other, that watches each package again under every link. They
/// also report every open, which ingress drops as read-only: watching a directory opens
/// it, so the recursive walk would queue events for itself. The root itself is watched
/// even when it is a link.
fn native_watcher(handler: impl notify::EventHandler) -> notify::Result<RecommendedWatcher> {
    RecommendedWatcher::new(
        handler,
        Config::default()
            .with_follow_symlinks(false)
            .with_event_kinds(EventKindMask::CORE | EventKindMask::ACCESS_CLOSE),
    )
}

/// Hand a native watcher to a reaper. It counts as stranded, and keeps its
/// slot in `budget`, until its drop returns; if no reaper thread can start it
/// is leaked and stays counted.
fn release_watcher(budget: &Arc<NativeBudget>, watcher: Option<RecommendedWatcher>) {
    let Some(watcher) = watcher else {
        return;
    };
    budget.stranded.fetch_add(1, Ordering::AcqRel);
    let slot = Arc::new(std::sync::Mutex::new(Some(watcher)));
    let reaped = Arc::clone(&slot);
    let reaper_budget = Arc::clone(budget);
    #[cfg(test)]
    let hold = budget.hold_reapers.lock().unwrap().clone();
    let spawned = std::thread::Builder::new()
        .name("notify-reaper".into())
        .spawn(move || {
            #[cfg(test)]
            if let Some(hold) = hold {
                let (released, changed) = &*hold;
                let mut released = released.lock().unwrap();
                while !*released {
                    released = changed.wait(released).unwrap();
                }
            }
            drop(reaped.lock().unwrap().take());
            reaper_budget.stranded.fetch_sub(1, Ordering::AcqRel);
            reaper_budget.free();
        });
    if spawned.is_err()
        && let Some(watcher) = slot.lock().unwrap().take()
    {
        std::mem::forget(watcher);
    }
}

impl Drop for WatchSignals {
    fn drop(&mut self) {
        self.release_native();
    }
}

/// Owned by the elected leader, never by a reader or a second durable work queue.
pub struct WatchSignals {
    root: PathBuf,
    watcher: Option<RecommendedWatcher>,
    sender: SyncSender<Signal>,
    receiver: Receiver<Signal>,
    generation: Arc<AtomicU64>,
    overflow: Arc<AtomicBool>,
    pending: DirtyBatch,
    executable: Option<PathBuf>,
    acknowledged_generation: u64,
    first_signal: Option<Instant>,
    last_signal: Option<Instant>,
    urgent: bool,
    degraded: bool,
    /// Published copy of `degraded` for lock-free health reads, shared across
    /// every replacement watcher; this watcher reports under `epoch`.
    health: Arc<WatcherHealth>,
    epoch: u64,
    /// Set once by the owning worker; ingress wakes it after each signal.
    waker: Arc<std::sync::OnceLock<Waker>>,
    /// Cleared when the native watcher is released: its callbacks then do
    /// nothing (no health, no events, no wakes).
    live: Arc<std::sync::Mutex<bool>>,
    /// Drops changes that can't affect the index, while it is on (#2099).
    filter: Filter,
    /// The generation the running attempt started from, and what raised it first since.
    attempt: Option<u64>,
    stopped_by: Option<StoppedBy>,
    /// The budget this watcher's native slot belongs to.
    budget: Arc<NativeBudget>,
    /// The native callback, for tests to deliver events directly.
    #[cfg(test)]
    callback: Arc<dyn Fn(notify::Result<Event>) + Send + Sync>,
    /// Test-only: run once in this watcher's callback, under its lock.
    #[cfg(test)]
    pause_callback: TestHook,
    /// Test-only: run once in this watcher's callback, while classifying.
    #[cfg(test)]
    pause_classify: TestHook,
    /// The paths of each native event, once its effects are complete, dropped events included.
    #[cfg(feature = "test-support")]
    judged: Arc<std::sync::OnceLock<mpsc::Sender<Vec<PathBuf>>>>,
    /// Test-only: run once when a caller finds a callback holding the lock.
    #[cfg(test)]
    ingress_waiting: TestHook,
}

impl WatchSignals {
    /// The adapter does not elect a leader or retry registration on its own.
    pub fn new(root: PathBuf) -> Self {
        Self::publishing(root, Arc::new(WatcherHealth::default()))
    }

    pub fn publishing(root: PathBuf, health: Arc<WatcherHealth>) -> Self {
        Self::construct(root, true, health)
    }

    /// Like `publishing`; `native: false` (fixtures only, #720) installs no OS
    /// delivery, with the same synthetic ingress, generations and acknowledgment.
    #[doc(hidden)]
    pub fn publishing_with_native(root: PathBuf, health: Arc<WatcherHealth>, native: bool) -> Self {
        Self::construct(root, native, health)
    }

    #[doc(hidden)]
    pub fn synthetic_for_tests(root: PathBuf) -> Self {
        Self::construct(root, false, Arc::new(WatcherHealth::default()))
    }

    fn construct(root: PathBuf, native: bool, health: Arc<WatcherHealth>) -> Self {
        Self::construct_in(root, native, health, NativeBudget::global())
    }

    fn construct_in(
        root: PathBuf,
        native: bool,
        health: Arc<WatcherHealth>,
        budget: Arc<NativeBudget>,
    ) -> Self {
        // Preserve short bursts beyond one bounded drain without treating a
        // repeated path as lost input. Actual channel overflow still forces full.
        let (sender, receiver) = mpsc::sync_channel(MAX_DIRTY_PATHS * 4);
        let generation = Arc::new(AtomicU64::new(1));
        let overflow = Arc::new(AtomicBool::new(false));
        let callback_sender = sender.clone();
        let callback_generation = Arc::clone(&generation);
        let callback_overflow = Arc::clone(&overflow);
        let callback_root = root.clone();
        let callback_executable = std::env::current_exe().ok();
        let waker = Arc::new(std::sync::OnceLock::new());
        let callback_waker = Arc::clone(&waker);
        let filter = Filter::default();
        let callback_filter = filter.clone();
        let epoch = health.begin_epoch();
        let callback_health = Arc::clone(&health);
        let live = Arc::new(std::sync::Mutex::new(true));
        let callback_live = Arc::clone(&live);
        #[cfg(test)]
        let pause_callback: TestHook = Default::default();
        #[cfg(test)]
        let callback_pause = Arc::clone(&pause_callback);
        #[cfg(test)]
        let pause_classify: TestHook = Default::default();
        #[cfg(test)]
        let classify_pause = Arc::clone(&pause_classify);
        #[cfg(feature = "test-support")]
        let judged_events: Arc<std::sync::OnceLock<mpsc::Sender<Vec<PathBuf>>>> =
            Default::default();
        #[cfg(feature = "test-support")]
        let callback_judged = Arc::clone(&judged_events);
        let callback = Arc::new(move |event: notify::Result<Event>| {
            // Classification may read file metadata: never under the lock.
            #[cfg(test)]
            {
                let pause = classify_pause.lock().unwrap().take();
                if let Some(pause) = pause {
                    pause();
                }
            }
            let classified = Instant::now();
            let judged = unindexed::judge(
                &callback_filter,
                &event,
                &callback_root,
                callback_executable.as_deref(),
            );
            if crate::diagnostic_markers::diagnostics_enabled() {
                crate::diagnostic_markers::diagnostic_marker(
                    "-",
                    "watch_event",
                    &event_detail(
                        &event,
                        judged.ingress != Ingress::Drop,
                        classified.elapsed(),
                    ),
                );
            }
            // A released watcher has no authority over the checkout. The
            // lock is held only through the short effects below, so a
            // release waits for a callback already past this check.
            let live = callback_live
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !*live {
                return;
            }
            #[cfg(test)]
            {
                let pause = callback_pause.lock().unwrap().take();
                if let Some(pause) = pause {
                    pause();
                }
            }
            #[cfg(feature = "test-support")]
            let paths = match &event {
                Ok(event) => event.paths.clone(),
                Err(error) => error.paths.clone(),
            };
            match judged.settle(&callback_filter) {
                Ingress::Drop => {}
                Ingress::Wake => wake(&callback_waker),
                Ingress::Capture => {
                    // A watcher error is published at once, not when the worker drains.
                    if let Err(error) = &event {
                        callback_health.degrade(epoch, error_reason(error));
                    }
                    accept(
                        &callback_sender,
                        &callback_generation,
                        &callback_overflow,
                        &callback_waker,
                        &callback_filter,
                        event,
                    );
                }
            }
            #[cfg(feature = "test-support")]
            if let Some(judged) = callback_judged.get() {
                let _ = judged.send(paths);
            }
        });
        // A native watcher first reserves its slot; past the budget none is
        // created and the checkout runs degraded.
        let native_callback = Arc::clone(&callback);
        let (watcher, setup_failure) = if !native {
            (None, None)
        } else if !budget.reserve() {
            (None, Some(WatcherDegradedReason::Budget))
        } else {
            match native_watcher(move |event| native_callback(event)) {
                Ok(mut watcher) => match watcher.watch(&root, RecursiveMode::Recursive) {
                    Ok(()) => (Some(watcher), None),
                    Err(error) => {
                        // A failed setup is torn down off this thread too;
                        // it keeps its slot until that teardown returns.
                        *live
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
                        release_watcher(&budget, Some(watcher));
                        (None, Some(setup_reason(&error)))
                    }
                },
                Err(error) => {
                    budget.free();
                    (None, Some(setup_reason(&error)))
                }
            }
        };
        if let Some(reason) = setup_failure {
            report_degraded(&root, reason);
        }
        let degraded = setup_failure.is_some();
        health.publish_setup(epoch, watcher.is_some(), setup_failure);
        Self {
            root,
            watcher,
            sender,
            receiver,
            generation,
            overflow,
            executable: std::env::current_exe().ok(),
            acknowledged_generation: 0,
            pending: DirtyBatch {
                generation: 1,
                full: true, // Wake, restart and takeover require a full inventory.
                paths: BTreeSet::new(),
            },
            first_signal: None,
            last_signal: None,
            urgent: true,
            degraded,
            health,
            epoch,
            waker,
            live,
            filter,
            attempt: None,
            stopped_by: None,
            budget,
            #[cfg(test)]
            callback,
            #[cfg(test)]
            pause_callback,
            #[cfg(test)]
            pause_classify,
            #[cfg(feature = "test-support")]
            judged: judged_events,
            #[cfg(test)]
            ingress_waiting: Default::default(),
        }
    }

    /// Release the native watcher: once this returns its callbacks do nothing
    /// (a callback already past its check finishes first), and its teardown
    /// runs on a reaper (Decision 0009 §§2, 5).
    fn release_native(&mut self) {
        let mut live = self.lock_ingress();
        *live = false;
        drop(live);
        release_watcher(&self.budget, self.watcher.take());
    }

    /// Wake `waker` after every accepted signal, and every rules file change, from now on.
    pub fn set_waker(&self, waker: Waker) {
        let _ = self.waker.set(waker);
    }

    /// The live ingress generation, incremented before any wake. A reader
    /// compares it with the acknowledged generation without taking a lock.
    pub fn generation_handle(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.generation)
    }

    /// Keep native and synthetic accepted ingress behind the final queue gate
    /// through the durable FIFO claim. Classification happens outside this lock.
    pub(crate) fn lock_ingress(&self) -> std::sync::MutexGuard<'_, bool> {
        match self.live.try_lock() {
            Ok(live) => live,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                // A callback is applying its effects: wait for it.
                #[cfg(test)]
                {
                    let hook = self.ingress_waiting.lock().unwrap().take();
                    if let Some(hook) = hook {
                        hook();
                    }
                }
                self.live
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            }
        }
    }

    /// Send the paths of each native event to `judged` from now on, once it counts or is dropped.
    #[cfg(feature = "test-support")]
    pub fn report_judged_for_tests(&self, judged: mpsc::Sender<Vec<PathBuf>>) {
        let _ = self.judged.set(judged);
    }

    pub fn acknowledged_generation(&self) -> u64 {
        self.acknowledged_generation
    }

    /// Ingress intent other than an unacknowledged generation: the initial or
    /// forced full inventory, unless a verified capture already accounted for
    /// this degraded watcher's generation.
    pub fn full_intent(&self) -> bool {
        !self.degraded && (self.pending.full || self.urgent)
    }

    /// This is set synchronously at ingress, before debounce or a channel drain.
    /// The initial full inventory and replacement watcher remain unacknowledged.
    pub fn accepted_unacked(&self) -> bool {
        let unacknowledged = self.generation.load(Ordering::SeqCst) != self.acknowledged_generation;
        // Failure leaves full/urgent/degraded sticky for periodic fallback, but
        // a verified capture already accounted for this degraded generation.
        // Only genuinely new ingress (including require_full) has priority now.
        if self.degraded {
            return unacknowledged;
        }
        self.pending.full || self.urgent || unacknowledged
    }

    pub fn degraded(&self) -> bool {
        self.degraded
    }

    /// Fixture-only: suppress asynchronous OS delivery while preserving the
    /// exact bounded synthetic ingress, generation and acknowledgment logic.
    #[doc(hidden)]
    pub fn disable_native_watcher_for_tests(&mut self) {
        self.release_native();
    }

    pub fn watching(&self) -> bool {
        self.watcher.is_some() && !self.degraded
    }

    /// Wake/restart/failed publication must force a fresh full reconciliation.
    pub fn require_full(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.pending.full = true;
        self.urgent = true;
    }

    /// Feed the same bounded ingress used by notify's actual callback. A
    /// runtime error or a dropped signal forces a full inventory.
    pub fn submit_event(&self, event: notify::Result<Event>) {
        let judged = unindexed::judge(&self.filter, &event, &self.root, self.executable.as_deref());
        if judged.is_noise() {
            return;
        }
        // Fixture ingress uses the callback's claim fence, including
        // after a test disables native delivery. Classification stays outside.
        let _ingress = self.lock_ingress();
        match judged.settle(&self.filter) {
            Ingress::Drop => {}
            Ingress::Wake => wake(&self.waker),
            Ingress::Capture => {
                // As in the callback: an error is published before it is queued.
                if let Err(error) = &event {
                    self.health.degrade(self.epoch, error_reason(error));
                }
                accept(
                    &self.sender,
                    &self.generation,
                    &self.overflow,
                    &self.waker,
                    &self.filter,
                    event,
                );
            }
        }
    }

    /// Take what is queued now. Waits only for a callback that is applying its short effects,
    /// never for a continuously active producer.
    /// The caller must drain again before acting on a batch or checking its cutoff.
    pub fn drain(&mut self) -> DirtyBatch {
        // An error this watcher reported may have been dropped as overflow;
        // its published decision still puts the owner in degraded mode.
        if !self.degraded
            && let Some(reason) = self.health.degraded_in(self.epoch)
        {
            self.fail(reason);
        }
        // Under the lock, so that a new generation comes with the change that raised it, or with
        // the overflow. No callback can add to the queue meanwhile, so its capacity is the bound.
        let (signals, overflow, generation) = {
            let _ingress = self.lock_ingress();
            (
                self.receiver.try_iter().collect::<Vec<_>>(),
                self.overflow.swap(false, Ordering::SeqCst),
                self.generation.load(Ordering::SeqCst),
            )
        };
        for signal in signals {
            if self.stopped_by.is_none()
                && self.attempt.is_some_and(|start| signal.generation > start)
            {
                self.stopped_by = Some(match &signal.event {
                    Ok(event) => StoppedBy::Change(event.clone()),
                    Err(_) => StoppedBy::WatcherError,
                });
            }
            match signal.event {
                Ok(event) => self.record(&event, signal.received_at),
                Err(error) => self.fail(error_reason(&error)),
            }
        }
        if overflow {
            self.pending.full = true;
            self.urgent = true;
            if self.attempt.is_some() {
                self.stopped_by.get_or_insert(StoppedBy::LostEvents);
            }
        }
        self.pending.generation = generation;
        if self.degraded {
            self.pending.full = true;
            self.urgent = true;
        }
        self.pending.clone()
    }

    /// The single leader stream can use this deadline rather than sleeping in
    /// drain. Continuous edits never delay a batch beyond the first 250 ms.
    pub fn next_deadline(&self) -> Option<Instant> {
        if self.urgent || self.degraded {
            return Some(Instant::now());
        }
        match (self.first_signal, self.last_signal) {
            (Some(first), Some(last)) => Some((last + QUIET).min(first + MAX_WAIT)),
            _ => None,
        }
    }

    pub fn batch_ready_at(&self, now: Instant) -> bool {
        self.urgent || self.degraded || self.next_deadline().is_some_and(|deadline| now >= deadline)
    }

    /// Call only after a verified publication (or verified unchanged capture)
    /// accounts for the batch. A concurrent event leaves the dirty bit set.
    pub fn acknowledge(&mut self, batch: &DirtyBatch) -> bool {
        self.drain();
        if self.pending.generation != batch.generation
            || (self.pending.full && !batch.full)
            || self.generation.load(Ordering::SeqCst) != batch.generation
        {
            return false;
        }
        self.pending.paths.clear();
        self.pending.full = self.degraded;
        self.first_signal = None;
        self.last_signal = None;
        self.urgent = self.degraded;
        // An event racing the clear remains in the channel and invalidates the
        // acknowledged generation; force a full inventory if its timing is uncertain.
        if self.generation.load(Ordering::SeqCst) != batch.generation {
            self.pending.full = true;
            self.urgent = true;
            return false;
        }
        self.acknowledged_generation = batch.generation;
        true
    }

    /// Drop changes that `unindexed` says can't affect the index, from now on. Call it once the
    /// comparison it comes from is acknowledged at `generation`. A change that arrived since
    /// keeps the filter as it is: the next comparison brings its own.
    pub(crate) fn ignore_unindexed(&self, unindexed: Unindexed, generation: u64) {
        let _ingress = self.lock_ingress();
        if !self.degraded && self.generation.load(Ordering::SeqCst) == generation {
            self.filter.set(Some(Arc::new(unindexed)));
        }
    }

    /// An indexing attempt starts from `generation`: remember the first change after it.
    pub(crate) fn begin_attempt(&mut self, generation: u64) {
        self.attempt = Some(generation);
        self.stopped_by = None;
    }

    /// The kind of the first change since the attempt began, as seen from its comparison.
    pub(crate) fn stopped_by(&self, unindexed: &Unindexed) -> Option<ChangeKind> {
        Some(match self.stopped_by.as_ref()? {
            StoppedBy::Change(event) => unindexed.kind(event),
            StoppedBy::WatcherError => ChangeKind {
                what: "watcher_error",
                how: "other",
            },
            StoppedBy::LostEvents => ChangeKind {
                what: "lost_events",
                how: "other",
            },
        })
    }

    fn fail(&mut self, reason: WatcherDegradedReason) {
        if !self.degraded {
            report_degraded(&self.root, reason);
        }
        self.degraded = true;
        self.health.degrade(self.epoch, reason);
        self.pending.full = true;
        self.urgent = true;
        self.release_native();
    }

    /// Direct feed for the leader's wider event loop. The normal notify callback
    /// goes through `submit`; both paths share event classification.
    pub fn observe_event(&mut self, event: &Event) {
        if !whole_checkout(event, &self.root)
            && (read_only(event.kind)
                || certainly_excluded(event, &self.root, self.executable.as_deref()))
        {
            return;
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.filter.set(None);
        self.record(event, Instant::now());
    }

    fn record(&mut self, event: &Event, received_at: Instant) {
        self.first_signal.get_or_insert(received_at);
        self.last_signal = Some(received_at);
        if whole_checkout(event, &self.root) {
            self.pending.full = true;
            self.urgent = true;
        }
        // A rename must include both endpoints; an incomplete backend event
        // needs a full walk to discover the missing endpoint.
        if matches!(event.kind, EventKind::Modify(ModifyKind::Name(_))) && event.paths.len() != 2 {
            self.pending.full = true;
        }
        if matches!(
            event.kind,
            EventKind::Create(_)
                | EventKind::Remove(_)
                | EventKind::Access(_)
                | EventKind::Modify(ModifyKind::Metadata(_))
        ) {
            self.pending.full = true;
        }
        for path in &event.paths {
            let absolute = if path.is_absolute() {
                path.clone()
            } else {
                self.root.join(path)
            };
            let Ok(relative) = absolute.strip_prefix(&self.root) else {
                self.pending.full = true;
                continue;
            };
            if relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            {
                self.pending.full = true;
                continue;
            }
            if relevant_input(relative) || !source(relative) || !safe_regular(&self.root, relative)
            {
                self.pending.full = true;
            }
            self.pending.paths.insert(relative.to_path_buf());
            if self.pending.paths.len() > MAX_DIRTY_PATHS {
                self.pending.full = true;
                self.urgent = true;
                self.pending.paths.clear();
            }
        }
    }
}

// Never use extension alone to classify symlinks, disappeared paths or a
// symlinked ancestor as an ordinary source edit. Capture still walks no-follow.
fn safe_regular(root: &Path, relative: &Path) -> bool {
    let mut path = root.to_path_buf();
    for part in relative.components() {
        path.push(part);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return false;
        };
        if path == root.join(relative) {
            return meta.file_type().is_file();
        }
        if !meta.file_type().is_dir() {
            return false;
        }
    }
    false
}

fn source(path: &Path) -> bool {
    crate::capture::language_of_path(path).is_some()
}

fn relevant_input(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|e| e.to_str()),
        Some(".gitignore" | ".ignore")
    ) || path.components().count() == 1 && path.to_str().is_some_and(crate::capture::is_root_input)
}
#[cfg(test)]
mod source_relevance_tests {
    use super::*;

    #[test]
    fn script_sources_are_relevant() {
        for relevant in [
            "a.ts", "a.tsx", "a.mts", "a.cts", "a.d.ts", "dir/a.js", "a.jsx",
        ] {
            assert!(source(Path::new(relevant)), "{relevant}");
        }
        for irrelevant in ["a.JSX", "a.TS", "a.go", "a"] {
            assert!(!source(Path::new(irrelevant)), "{irrelevant}");
        }
    }
}

#[cfg(test)]
mod ingress_tests {
    use super::*;

    /// #1355: the `watch_event` marker names the event kind, any notify
    /// flag, whether it was accepted and its first path of how many.
    #[test]
    fn the_watch_event_marker_names_kind_flag_relevance_and_path() {
        let event = Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Content,
        )))
        .add_path(PathBuf::from("/w/src/a.rs"))
        .add_path(PathBuf::from("/w/src/b.rs"));
        assert_eq!(
            event_detail(&Ok(event), true, Duration::from_micros(7)),
            "kind=Modify(Data(Content)) flag=None relevant=true classify_us=7 paths=2 path=/w/src/a.rs"
        );
        let rescan = Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        assert_eq!(
            event_detail(&Ok(rescan), true, Duration::ZERO),
            "kind=Other flag=Some(Rescan) relevant=true classify_us=0 paths=0 path="
        );
        let error = event_detail(&Err(notify::Error::generic("lost")), true, Duration::ZERO);
        assert!(error.starts_with("kind=error relevant=true classify_us=0 error="));
    }
    #[test]
    fn running_executable_inside_excluded_target_forces_reconciliation() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        fs::create_dir(&target).unwrap();
        let executable = target.join("trellis");
        let other = target.join("scratch.js");
        fs::write(&executable, "binary").unwrap();
        fs::write(&other, "noise").unwrap();
        let event = |path: PathBuf| {
            Event::new(EventKind::Modify(ModifyKind::Data(
                notify::event::DataChange::Content,
            )))
            .add_path(path)
        };
        assert!(certainly_excluded(
            &event(other),
            root.path(),
            Some(&executable)
        ));
        assert!(!certainly_excluded(
            &event(executable.clone()),
            root.path(),
            Some(&executable)
        ));
        let alias = target.join("alias");
        std::os::unix::fs::symlink(&executable, &alias).unwrap();
        assert!(!certainly_excluded(
            &event(alias),
            root.path(),
            Some(&executable)
        ));
    }

    /// #1567: `git status` creates and removes `.git/index.lock`. A path that
    /// has disappeared below a directory capture excludes by name is certain
    /// noise; every other disappeared path keeps the conservative rule.
    #[test]
    fn a_disappeared_path_is_certain_only_below_a_directory_excluded_by_layout() {
        use notify::event::{CreateKind, RemoveKind, RenameMode};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("work");
        let executable = temp.path().join("trellis");
        fs::write(&executable, "binary").unwrap();
        for dir in [
            ".git/objects",
            "nested/.git",
            "node_modules",
            ".venv",
            ".trellis",
            "target",
            "dist",
            "build",
            "src/main/java/target",
            "src/test/java/dist",
            "src/testFixtures/java/build",
            "src",
            "worktree",
            "elsewhere/.git",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        // A linked worktree's or submodule's `.git` is a file, not a directory.
        fs::write(root.join("worktree/.git"), "gitdir: ../.git/worktrees/w\n").unwrap();
        std::os::unix::fs::symlink(root.join("elsewhere"), root.join("link")).unwrap();
        std::os::unix::fs::symlink(root.join("elsewhere/.git"), root.join("src/.git")).unwrap();
        let excluded = |kind: EventKind, paths: &[&str]| {
            let event = paths.iter().fold(Event::new(kind), |event, path| {
                event.add_path(root.join(path))
            });
            certainly_excluded(&event, &root, Some(&executable))
        };
        let created = EventKind::Create(CreateKind::File);
        let removed = EventKind::Remove(RemoveKind::Any);
        let renamed = EventKind::Modify(ModifyKind::Name(RenameMode::Both));
        for gone in [
            ".git/index.lock",
            ".git/objects/tmp_obj_1/pack",
            "nested/.git/index.lock",
            "node_modules/pkg/index.js",
            ".venv/lib/site.py",
            ".trellis/rules.toml.tmp",
            "target/debug/gone.o",
            "dist/tmp/gone.js",
        ] {
            assert!(excluded(created, &[gone]), "create of {gone}");
            assert!(excluded(removed, &[gone]), "remove of {gone}");
        }
        // Git writes `index.lock`, then renames it over `index`.
        fs::write(root.join(".git/index"), "index").unwrap();
        assert!(excluded(renamed, &[".git/index.lock", ".git/index"]));
        for uncertain in [
            // The conservative rule everywhere else.
            "src/gone.js",
            "gone/old.js",
            "src/main/java/target/gone.java",
            "src/test/java/dist/gone.java",
            "src/testFixtures/java/build/gone.java",
            // A `build/` directory is captured, subject to ignore rules (#1651).
            "build/tmp/gone.java",
            "target/gone/../../src/gone.js",
            "target/.gitignore",
            "dist/nested/.ignore",
            // The excluded directory itself went, or never was one.
            "missing/.git",
            "missing/.git/index.lock",
            "worktree/.git/index.lock",
            // Reached through a symlink.
            "link/.git/index.lock",
            "src/.git/index.lock",
        ] {
            assert!(!excluded(removed, &[uncertain]), "remove of {uncertain}");
        }
        // A rename naming one end only: the other end is unknown and may be a
        // source, as when `.git/transient` is renamed to `changed.js` and
        // FSEvents reports the old path alone.
        for one_ended in [
            RenameMode::Any,
            RenameMode::From,
            RenameMode::To,
            RenameMode::Both,
        ] {
            let kind = EventKind::Modify(ModifyKind::Name(one_ended));
            assert!(!excluded(kind, &[".git/transient"]), "{one_ended:?}");
            assert!(
                !excluded(kind, &["node_modules/pkg/gone.js"]),
                "{one_ended:?}"
            );
        }
        // A rename with one end outside the excluded directory is still mixed.
        assert!(!excluded(renamed, &[".git/index.lock", "src/gone.js"]));
        assert!(excluded(renamed, &["target/gone.o", "dist/gone.js"]));
        fs::write(root.join("target/present.js"), "noise").unwrap();
        assert!(!excluded(removed, &["target/present.js/child"]));
        assert!(!excluded(
            EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
            &["target/present.js"]
        ));
        assert!(!excluded(renamed, &["target/gone.js", "src/gone.js"]));
        assert!(!excluded(renamed, &["src/gone.js", "dist/gone.js"]));
        fs::remove_dir_all(root.join("target")).unwrap();
        assert!(!excluded(removed, &["target/gone.o"]));
        fs::remove_dir_all(root.join(".git")).unwrap();
        assert!(!excluded(removed, &[".git"]));
        assert!(!excluded(removed, &[".git/index.lock"]));
    }
}

#[cfg(test)]
mod health_epoch_tests {
    use super::*;

    /// #138 item 22: a report from a replaced watcher never changes the
    /// current watcher's published health.
    #[test]
    fn a_replaced_watcher_cannot_mark_the_current_one_degraded() {
        let health = WatcherHealth::default();
        let replaced = health.begin_epoch();
        let current = health.begin_epoch();
        health.degrade(replaced, WatcherDegradedReason::Runtime);
        assert!(!health.degraded());
        health.degrade(current, WatcherDegradedReason::Runtime);
        assert!(health.degraded());
        health.reset();
        assert!(!health.degraded());
        health.degrade(current, WatcherDegradedReason::Runtime);
        assert!(!health.degraded(), "a reset ends the current epoch too");
    }

    /// A stale report paused after reading the epoch, resumed after the
    /// replacement began and reported healthy, changes nothing.
    #[test]
    fn a_stale_report_paused_across_replacement_is_dropped() {
        let health = Arc::new(WatcherHealth::default());
        let old = health.begin_epoch();
        let (paused_tx, paused_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel::<()>();
        *health.after_load.lock().unwrap() = Some(Box::new(move || {
            paused_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
        }));
        let stale = {
            let health = Arc::clone(&health);
            std::thread::spawn(move || health.degrade(old, WatcherDegradedReason::Runtime))
        };
        paused_rx.recv().unwrap();
        health.begin_epoch();
        resume_tx.send(()).unwrap();
        stale.join().unwrap();
        assert!(!health.degraded(), "the replaced watcher's error leaked");
    }

    /// An error the callback publishes during setup survives setup.
    #[test]
    fn a_setup_error_from_the_callback_is_not_cleared() {
        let health = WatcherHealth::default();
        let epoch = health.begin_epoch();
        health.degrade(epoch, WatcherDegradedReason::Runtime); // the OS callback, mid-setup
        health.publish_setup(epoch, true, None);
        assert!(health.degraded());
    }

    /// A degradation that health no longer shows, because a new epoch began
    /// or not, is still visible in the witness.
    #[test]
    fn the_witness_keeps_a_degradation_the_health_bit_lost() {
        let health = WatcherHealth::default();
        let epoch = health.begin_epoch();
        health.publish_setup(epoch, true, None);
        let baseline = health.witness();
        assert!(baseline.native && !baseline.degraded);
        assert_eq!(health.witness(), baseline, "an unchanged reading");
        health.degrade(epoch, WatcherDegradedReason::Runtime);
        let replacement = health.begin_epoch();
        health.publish_setup(replacement, true, None);
        let after = health.witness();
        assert!(
            after.native && !after.degraded,
            "health looks healthy again"
        );
        assert_eq!(after.degradations, baseline.degradations + 1);
        assert_ne!(after, baseline);
    }

    /// A new epoch is not native until its setup publishes a native watcher.
    #[test]
    fn a_new_epoch_is_not_native_until_setup_publishes() {
        let health = WatcherHealth::default();
        let epoch = health.begin_epoch();
        assert!(!health.witness().native);
        health.publish_setup(epoch, false, None);
        assert!(!health.witness().native);
        health.publish_setup(epoch, true, None);
        assert!(health.witness().native);
    }
}

#[cfg(test)]
mod reaper_tests {
    use super::*;

    /// A test's own native-watcher budget, with its reapers held until
    /// `open`; nothing it counts is shared with other tests.
    struct Budget(Arc<NativeBudget>);
    impl Budget {
        fn held(limit: usize) -> Self {
            let budget = Arc::new(NativeBudget::new(limit));
            *budget.hold_reapers.lock().unwrap() = Some(Arc::new((
                std::sync::Mutex::new(false),
                std::sync::Condvar::new(),
            )));
            Self(budget)
        }
        fn open(&self) {
            if let Some(gate) = self.0.hold_reapers.lock().unwrap().take() {
                *gate.0.lock().unwrap() = true;
                gate.1.notify_all();
            }
        }
        /// Wait until no native watcher holds a slot in this budget.
        fn drained(&self) {
            let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
            while self.0.held() != 0 {
                assert!(Instant::now() < deadline, "reapers never finished");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        fn signals(&self, root: &Path, health: &Arc<WatcherHealth>) -> WatchSignals {
            WatchSignals::construct_in(
                root.to_path_buf(),
                true,
                Arc::clone(health),
                Arc::clone(&self.0),
            )
        }
    }
    impl Drop for Budget {
        fn drop(&mut self) {
            self.open();
        }
    }

    fn hook(run: impl FnOnce() + Send + 'static) -> Option<Box<dyn FnOnce() + Send>> {
        Some(Box::new(run))
    }

    /// Decision 0009 §§2, 5 (amended): a native watcher holds its slot from
    /// creation until its teardown returns, so stuck teardowns can never
    /// exceed the budget, even across a replacement that creates the new
    /// watcher before releasing the old. At the budget a checkout degrades.
    #[test]
    fn the_native_budget_counts_active_and_stranded_watchers() {
        let temp = tempfile::tempdir().unwrap();
        let budget = Budget::held(3);
        let health = || Arc::new(WatcherHealth::default());
        let first = budget.signals(temp.path(), &health());
        let second = budget.signals(temp.path(), &health());
        assert!(first.watcher.is_some() && second.watcher.is_some());
        // A replacement: the new watcher exists before the old is released.
        let replacement = budget.signals(temp.path(), &health());
        assert!(replacement.watcher.is_some());
        drop(first);
        assert_eq!((budget.0.held(), budget.0.stranded()), (3, 1));
        // The stuck teardown still holds its slot: no fourth native watcher.
        let limited_health = health();
        let limited = budget.signals(temp.path(), &limited_health);
        assert!(
            limited.watcher.is_none(),
            "a native watcher past the budget"
        );
        assert!(limited_health.degraded());
        drop(limited);
        drop(second);
        drop(replacement);
        assert!(budget.0.stranded() <= 3, "more stranded than the budget");
        budget.open();
        budget.drained();
        let resumed = budget.signals(temp.path(), &health());
        assert!(resumed.watcher.is_some());
        drop(resumed);
        budget.drained();
    }

    /// Decision 0009 §5 (amended): a release waits for a callback that is
    /// applying its effects, and afterwards callbacks do nothing. The release
    /// is shown blocked on that callback (its waiting hook runs only when the
    /// lock is held), not inferred from timing.
    #[test]
    fn a_release_waits_for_an_in_flight_callback_and_silences_later_ones() {
        let temp = tempfile::tempdir().unwrap();
        let health = Arc::new(WatcherHealth::default());
        let watched =
            WatchSignals::construct(temp.path().to_path_buf(), false, Arc::clone(&health));
        let wakes = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&wakes);
        watched.set_waker(Arc::new(move || {
            counted.fetch_add(1, Ordering::AcqRel);
        }));
        let callback = Arc::clone(&watched.callback);
        let event = || {
            Ok(
                Event::new(EventKind::Modify(notify::event::ModifyKind::Any))
                    .add_path(temp.path().join("a.js")),
            )
        };
        let (paused_tx, paused) = std::sync::mpsc::sync_channel(1);
        let (resume_tx, resume) = std::sync::mpsc::sync_channel::<()>(1);
        *watched.pause_callback.lock().unwrap() = hook(move || {
            paused_tx.send(()).unwrap();
            let _ = resume.recv();
        });
        let (waiting_tx, waiting) = std::sync::mpsc::sync_channel(1);
        *watched.ingress_waiting.lock().unwrap() = hook(move || {
            waiting_tx.send(()).unwrap();
        });
        let in_flight = {
            let callback = Arc::clone(&callback);
            let event = event();
            std::thread::spawn(move || callback(event))
        };
        paused
            .recv_timeout(crate::testing::HANG_BACKSTOP)
            .expect("the callback never reached its effects");
        let releasing = std::thread::spawn(move || drop(watched));
        waiting
            .recv_timeout(crate::testing::HANG_BACKSTOP)
            .expect("the release did not wait for the in-flight callback");
        resume_tx.send(()).unwrap();
        in_flight.join().unwrap();
        releasing.join().unwrap();
        assert_eq!(wakes.load(Ordering::Acquire), 1, "the in-flight wake");
        callback(event());
        assert_eq!(
            wakes.load(Ordering::Acquire),
            1,
            "a released watcher's callback woke the worker"
        );
    }

    /// #1865: the native callback, too, wakes the worker for a rules file change and records no
    /// capture intent.
    #[test]
    fn the_callback_only_wakes_the_worker_for_a_rules_file() {
        let temp = tempfile::tempdir().unwrap();
        let rules = temp.path().join(crate::rules::RULES_PATH);
        fs::create_dir(rules.parent().unwrap()).unwrap();
        fs::write(&rules, "version = 1\n").unwrap();
        let mut watch = WatchSignals::synthetic_for_tests(temp.path().to_path_buf());
        let initial = watch.drain();
        assert!(watch.acknowledge(&initial));
        let wakes = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&wakes);
        watch.set_waker(Arc::new(move || {
            counted.fetch_add(1, Ordering::AcqRel);
        }));
        (watch.callback)(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Content,
        )))
        .add_path(rules)));
        assert_eq!(wakes.load(Ordering::Acquire), 1);
        assert!(!watch.accepted_unacked(), "a rules file is not captured");
    }

    /// Classification (which may read file metadata) runs outside the lock:
    /// a release is not held up by a callback still classifying, and that
    /// callback then does nothing.
    #[test]
    fn a_release_is_not_held_by_a_callback_still_classifying() {
        let temp = tempfile::tempdir().unwrap();
        let watched = WatchSignals::construct(
            temp.path().to_path_buf(),
            false,
            Arc::new(WatcherHealth::default()),
        );
        let wakes = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&wakes);
        watched.set_waker(Arc::new(move || {
            counted.fetch_add(1, Ordering::AcqRel);
        }));
        let callback = Arc::clone(&watched.callback);
        let (paused_tx, paused) = std::sync::mpsc::sync_channel(1);
        let (resume_tx, resume) = std::sync::mpsc::sync_channel::<()>(1);
        *watched.pause_classify.lock().unwrap() = hook(move || {
            paused_tx.send(()).unwrap();
            let _ = resume.recv();
        });
        // Either the release waits on the callback, or it finishes.
        let (outcome_tx, outcome) = std::sync::mpsc::channel();
        let waiting_tx = outcome_tx.clone();
        *watched.ingress_waiting.lock().unwrap() = hook(move || {
            let _ = waiting_tx.send("waited");
        });
        let classifying = {
            let callback = Arc::clone(&callback);
            let event = Ok(
                Event::new(EventKind::Modify(notify::event::ModifyKind::Any))
                    .add_path(temp.path().join("a.js")),
            );
            std::thread::spawn(move || callback(event))
        };
        paused
            .recv_timeout(crate::testing::HANG_BACKSTOP)
            .expect("the callback never classified");
        let releasing = std::thread::spawn(move || {
            drop(watched);
            let _ = outcome_tx.send("released");
        });
        let first = outcome
            .recv_timeout(crate::testing::HANG_BACKSTOP)
            .expect("the release neither waited nor finished");
        resume_tx.send(()).unwrap();
        classifying.join().unwrap();
        releasing.join().unwrap();
        assert_eq!(first, "released", "the release waited on classification");
        assert_eq!(
            wakes.load(Ordering::Acquire),
            0,
            "a callback classified before release acted after it"
        );
    }

    /// A watcher whose setup fails is torn down by a reaper, never on the
    /// constructing (checkout worker) thread.
    #[test]
    fn a_failed_watcher_setup_is_torn_down_by_a_reaper() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing");
        let budget = Budget::held(MAX_NATIVE_WATCHERS);
        let health = Arc::new(WatcherHealth::default());
        let failed = budget.signals(&missing, &health);
        assert!(failed.watcher.is_none());
        assert!(health.degraded());
        assert_eq!(
            health.witness().degraded_reason,
            Some(WatcherDegradedReason::Registration)
        );
        assert_eq!(
            (budget.0.stranded(), budget.0.held()),
            (1, 1),
            "the failed watcher was dropped on the constructing thread"
        );
        drop(failed);
        budget.open();
        budget.drained();
    }
}

/// notify 9 (#1387): rescans, root changes, walk errors, the FSEvents
/// stream-root limit and nested checkouts.
#[cfg(test)]
mod notify9_tests {
    use super::*;
    use notify::event::{AccessKind, DataChange, Flag, RemoveKind, RenameMode};

    /// A fixture watcher with synthetic ingress only, its initial full
    /// inventory acknowledged.
    fn synthetic(root: &Path) -> WatchSignals {
        let mut watch = WatchSignals::synthetic_for_tests(root.to_path_buf());
        let initial = watch.drain();
        assert!(watch.acknowledge(&initial));
        assert!(!watch.accepted_unacked());
        watch
    }

    /// Submit `event`; it must be accepted as an urgent full inventory.
    fn assert_urgent_full(watch: &mut WatchSignals, event: Event, what: &str) {
        let before = watch.drain().generation;
        watch.submit_event(Ok(event));
        assert!(watch.accepted_unacked(), "{what}: dropped");
        let batch = watch.drain();
        assert!(batch.generation > before, "{what}: no new generation");
        assert!(batch.full && watch.urgent, "{what}: not an urgent full");
        assert!(watch.batch_ready_at(Instant::now()), "{what}: debounced");
        assert!(watch.acknowledge(&batch));
    }

    /// Audit 1: a rescan forces a full inventory at once, with no path, at
    /// an ancestor of the root (where FSEvents reports `MustScanSubDirs`),
    /// and before any kind or path filter could drop it.
    #[test]
    fn a_rescan_forces_an_urgent_full_inventory_whatever_its_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        fs::create_dir(root.join("target")).unwrap();
        fs::write(root.join("target/out.js"), "noise").unwrap();
        let mut watch = synthetic(&root);
        let rescan = || Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert_urgent_full(&mut watch, rescan(), "path-less rescan");
        assert_urgent_full(
            &mut watch,
            rescan()
                .set_info("rescan: kernel dropped")
                .add_path(PathBuf::from("/")),
            "rescan at an ancestor",
        );
        // A kind and a path that alone are filtered as noise.
        assert_urgent_full(
            &mut watch,
            Event::new(EventKind::Access(AccessKind::Read))
                .set_flag(Flag::Rescan)
                .add_path(root.join("target/out.js")),
            "rescan on filtered noise",
        );
        let mut observed = synthetic(&root);
        let before = observed.drain().generation;
        observed.observe_event(
            &Event::new(EventKind::Access(AccessKind::Read))
                .set_flag(Flag::Rescan)
                .add_path(root.join("target/out.js")),
        );
        let batch = observed.drain();
        assert!(batch.generation > before && batch.full && observed.urgent);
    }

    /// Audit 2: a rename, move or delete of the root or an ancestor, in
    /// notify 9's FSEvents shape (`info = "root changed"`) and inotify's
    /// (an own-root event with no info), forces a full inventory at once.
    /// The worker's next step then finds the root lost (`root_changed`).
    #[test]
    fn a_root_change_forces_an_urgent_full_inventory() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("work");
        fs::create_dir(&root).unwrap();
        let mut watch = synthetic(&root);
        let parent = root.parent().unwrap().to_path_buf();
        for (event, what) in [
            (
                Event::new(EventKind::Remove(RemoveKind::Folder)),
                "FSEvents root removed",
            ),
            (
                Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From))),
                "FSEvents root renamed",
            ),
            (
                Event::new(EventKind::Remove(RemoveKind::Any)),
                "FSEvents root changed, no hint",
            ),
        ] {
            assert_urgent_full(
                &mut watch,
                event
                    .clone()
                    .set_info("root changed")
                    .add_path(root.clone()),
                what,
            );
            assert_urgent_full(
                &mut watch,
                event.set_info("root changed").add_path(parent.clone()),
                what,
            );
        }
        assert_urgent_full(
            &mut watch,
            Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(root.clone()),
            "inotify root deleted",
        );
        assert_urgent_full(
            &mut watch,
            Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
                .add_path(root.clone()),
            "inotify root moved",
        );
        // An ordinary change inside the root is debounced, not urgent.
        fs::write(root.join("a.js"), "function a() {}\n").unwrap();
        watch.submit_event(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
            DataChange::Content,
        )))
        .add_path(root.join("a.js"))));
        let batch = watch.drain();
        assert!(!batch.full && !watch.urgent);
        assert!(batch.paths.contains(Path::new("a.js")));
    }

    /// Audit 3: notify 9 reports each directory a recursive walk could not
    /// watch. One inside an always-excluded subtree loses nothing and
    /// leaves the watcher healthy; one elsewhere, or the watch limit
    /// anywhere, degrades it with a typed reason.
    #[test]
    fn walk_errors_degrade_with_a_reason_unless_inside_excluded_subtrees() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        fs::create_dir_all(root.join("target/private")).unwrap();
        fs::create_dir_all(root.join("src/private")).unwrap();
        let error = |kind: notify::ErrorKind, path: &str| {
            Err(notify::Error::new(kind).add_path(root.join(path)))
        };
        let watcher = |health: &Arc<WatcherHealth>| {
            let watch = WatchSignals::construct(root.clone(), false, Arc::clone(health));
            let wakes = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&wakes);
            watch.set_waker(Arc::new(move || {
                counted.fetch_add(1, Ordering::AcqRel);
            }));
            (watch, wakes)
        };
        let denied = || notify::ErrorKind::Io(std::io::ErrorKind::PermissionDenied.into());

        let health = Arc::new(WatcherHealth::default());
        let (watch, wakes) = watcher(&health);
        (watch.callback)(error(denied(), "target/private"));
        assert!(!health.degraded(), "an excluded subtree's walk error");
        assert_eq!(wakes.load(Ordering::Acquire), 0);
        (watch.callback)(error(denied(), "src/private"));
        let witness = health.witness();
        assert!(witness.degraded);
        assert_eq!(
            witness.degraded_reason,
            Some(WatcherDegradedReason::Runtime)
        );
        assert_eq!(wakes.load(Ordering::Acquire), 1);
        drop(watch);

        let health = Arc::new(WatcherHealth::default());
        let (mut watch, _) = watcher(&health);
        (watch.callback)(error(notify::ErrorKind::MaxFilesWatch, "target/private"));
        assert_eq!(
            health.witness().degraded_reason,
            Some(WatcherDegradedReason::WatchLimit)
        );
        let batch = watch.drain();
        assert!(batch.full && watch.degraded());
        // The first reason is sticky for the epoch.
        (watch.callback)(error(denied(), "src/private"));
        assert_eq!(
            health.witness().degraded_reason,
            Some(WatcherDegradedReason::WatchLimit)
        );
        health.reset();
        assert_eq!(health.witness().degraded_reason, None);
    }

    /// Fill `watch`'s bounded ingress until a further signal overflows.
    fn fill_ingress(watch: &WatchSignals, deliver: &dyn Fn(notify::Result<Event>)) {
        let source = watch.root.join("a.js");
        fs::write(&source, "function a() {}\n").unwrap();
        while !watch.overflow.load(Ordering::SeqCst) {
            deliver(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
                DataChange::Content,
            )))
            .add_path(source.clone())));
        }
    }

    /// Review of #1452: an error dropped as overflow still puts the owner in
    /// degraded mode, the witness and the worker agree, the native watcher is
    /// released, and once the full inventory is acknowledged only the
    /// periodic inventory remains. For both runtime reasons, through the
    /// native callback and through synthetic ingress.
    #[test]
    fn a_runtime_error_lost_to_full_ingress_still_degrades_the_owner() {
        let limit = || notify::Error::new(notify::ErrorKind::MaxFilesWatch);
        let lost = || notify::Error::generic("lost");
        let cases: [(&dyn Fn() -> notify::Error, _); 2] = [
            (&limit, WatcherDegradedReason::WatchLimit),
            (&lost, WatcherDegradedReason::Runtime),
        ];
        for (error, reason) in cases {
            for native in [true, false] {
                let what = format!("{reason:?} native={native}");
                let temp = tempfile::tempdir().unwrap();
                let root = fs::canonicalize(temp.path()).unwrap();
                let health = Arc::new(WatcherHealth::default());
                let budget = Arc::new(NativeBudget::new(1));
                let mut watch = WatchSignals::construct_in(
                    root.clone(),
                    native,
                    Arc::clone(&health),
                    Arc::clone(&budget),
                );
                assert_eq!(watch.watching(), native, "{what}");
                crate::testing::wait_until("the initial inventory acknowledged", || {
                    let batch = watch.drain();
                    watch.acknowledge(&batch)
                });
                let callback = Arc::clone(&watch.callback);
                let deliver: &dyn Fn(notify::Result<Event>) = if native {
                    &|event| callback(event)
                } else {
                    &|event| watch.submit_event(event)
                };
                // The queue is full, so the error frame below is dropped.
                fill_ingress(&watch, deliver);
                deliver(Err(error().add_path(root.join("src"))));
                assert_eq!(health.witness().degraded_reason, Some(reason), "{what}");
                assert!(!watch.degraded(), "{what}: decided before the drain");
                let batch = watch.drain();
                assert!(watch.degraded(), "{what}: the owner lost the decision");
                assert!(batch.full && watch.urgent, "{what}");
                assert!(watch.watcher.is_none(), "{what}: native watcher kept");
                let witness = health.witness();
                assert!(witness.degraded && witness.degraded_reason == Some(reason));
                // The queued frames drain; the full inventory is acknowledged.
                crate::testing::wait_until("the full inventory acknowledged", || {
                    let batch = watch.drain();
                    watch.acknowledge(&batch)
                });
                assert!(
                    !watch.accepted_unacked(),
                    "{what}: degraded ingress still has priority"
                );
                assert!(!watch.full_intent(), "{what}");
                assert!(watch.degraded() && health.degraded(), "{what}");
                drop(watch);
                crate::testing::wait_until("the native slot freed", || budget.held() == 0);
            }
        }
    }

    /// A full native-watcher budget is reported as `budget`.
    #[test]
    fn a_full_native_budget_degrades_for_budget() {
        let temp = tempfile::tempdir().unwrap();
        let health = Arc::new(WatcherHealth::default());
        let watch = WatchSignals::construct_in(
            temp.path().to_path_buf(),
            true,
            Arc::clone(&health),
            Arc::new(NativeBudget::new(0)),
        );
        assert!(watch.watcher.is_none());
        assert_eq!(
            health.witness().degraded_reason,
            Some(WatcherDegradedReason::Budget)
        );
        assert_eq!(
            setup_reason(&notify::Error::path_not_found()),
            WatcherDegradedReason::Registration
        );
        for limit in [
            notify::ErrorKind::MaxFilesWatch,
            notify::ErrorKind::WatchStartFailed,
        ] {
            assert_eq!(
                setup_reason(&notify::Error::new(limit)),
                WatcherDegradedReason::WatchLimit
            );
        }
    }

    /// A native watcher on `root` with its own budget, its initial full
    /// inventory acknowledged.
    fn native(root: &Path) -> WatchSignals {
        let mut watch = WatchSignals::construct_in(
            root.to_path_buf(),
            true,
            Arc::new(WatcherHealth::default()),
            Arc::new(NativeBudget::new(4)),
        );
        assert!(watch.watching(), "no native watcher on {}", root.display());
        crate::testing::wait_until("the initial inventory acknowledged", || {
            let batch = watch.drain();
            watch.acknowledge(&batch)
        });
        watch
    }

    /// Wait until `watch` has an urgent full inventory pending: only a
    /// whole-checkout event (a rescan or a root change) makes one here.
    fn wait_urgent(watch: &mut WatchSignals, what: &str) {
        crate::testing::wait_until(what, || {
            let batch = watch.drain();
            batch.full && watch.urgent
        });
    }

    /// Audits 2, 4 and 5 for a checkout nested inside another watched
    /// checkout: each owns its own watcher, and an edit inside the inner one
    /// reaches each in its own root's path form, as a targeted change rather
    /// than a full inventory. The inner root's move forces the inner
    /// checkout's urgent full inventory; the outer one sees a directory rename
    /// it must inventory. The events are those notify 9 reports from FSEvents,
    /// delivered through the native callback. Real OS delivery, which a
    /// loaded host can drop or delay (#1654), is tested end to end with the
    /// inventory fallback in `tests/daemon/watch.rs`.
    #[test]
    fn a_nested_checkout_sees_its_own_edits_and_root_change() {
        let temp = tempfile::tempdir().unwrap();
        let outer_root = fs::canonicalize(temp.path()).unwrap().join("outer");
        let inner_root = outer_root.join("inner");
        fs::create_dir_all(&inner_root).unwrap();
        fs::write(inner_root.join("a.js"), "function after() {}\n").unwrap();
        let mut outer = synthetic(&outer_root);
        let mut inner = synthetic(&inner_root);
        let edit = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
            .add_path(inner_root.join("a.js"));
        for (watch, reported) in [(&mut inner, "a.js"), (&mut outer, "inner/a.js")] {
            (watch.callback)(Ok(edit.clone()));
            let batch = watch.drain();
            assert_eq!(
                batch.paths,
                BTreeSet::from([PathBuf::from(reported)]),
                "{reported}"
            );
            assert!(!batch.full && !watch.urgent, "{reported}: not targeted");
            assert!(watch.acknowledge(&batch));
        }
        let moved = outer_root.join("moved");
        fs::rename(&inner_root, &moved).unwrap();
        (inner.callback)(Ok(Event::new(EventKind::Modify(ModifyKind::Name(
            RenameMode::From,
        )))
        .set_info("root changed")
        .add_path(inner_root.clone())));
        let batch = inner.drain();
        assert!(batch.full && inner.urgent, "the inner root change");
        // FSEvents names each end of a rename separately, without pairing.
        for path in [&inner_root, &moved] {
            (outer.callback)(Ok(Event::new(EventKind::Modify(ModifyKind::Name(
                RenameMode::Any,
            )))
            .add_path(path.clone())));
        }
        let batch = outer.drain();
        assert!(batch.full, "the outer copy of the inner root's move");
        assert!(
            batch.paths.contains(Path::new("inner")) && batch.paths.contains(Path::new("moved"))
        );
    }

    /// Audit 2 with real OS delivery: deleting a watched root forces an
    /// urgent full inventory.
    #[test]
    fn a_deleted_root_forces_an_urgent_full_inventory() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("work");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/a.js"), "function a() {}\n").unwrap();
        let mut watch = native(&root);
        fs::remove_dir_all(&root).unwrap();
        wait_urgent(&mut watch, "the root deletion");
    }

    /// Three packages under `root/packages` that link to each other, and to `outside`,
    /// through `node_modules`, as a pnpm workspace does (#1944). Returns their sources.
    ///
    /// This and its tests are Linux-only. They wait for real OS events, which a loaded Mac
    /// can drop (#1654), and FSEvents neither walks links nor reports opens.
    #[cfg(target_os = "linux")]
    fn linked_packages(root: &Path, outside: &Path) -> Vec<PathBuf> {
        use std::os::unix::fs::symlink;
        let packages = ["a", "b", "c"];
        fs::create_dir_all(outside).unwrap();
        for package in packages {
            let scope = root.join("packages").join(package).join("node_modules/@s");
            fs::create_dir_all(&scope).unwrap();
            fs::create_dir(scope.join("../../src")).unwrap();
            symlink(outside, scope.join("outside")).unwrap();
            for other in packages.iter().filter(|other| **other != package) {
                symlink(root.join("packages").join(other), scope.join(other)).unwrap();
            }
        }
        let sources: Vec<_> = packages
            .iter()
            .map(|package| PathBuf::from(format!("packages/{package}/src/index.js")))
            .collect();
        for source in &sources {
            fs::write(root.join(source), "function before() {}\n").unwrap();
        }
        sources
    }

    /// #1944: the native watcher reports each package's edit at its own path, nothing
    /// through a link, no link loop, and no opened file. It still reports a close after a
    /// write.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_native_watcher_follows_no_link_and_reports_no_open() {
        let temp = tempfile::tempdir().unwrap();
        let temp = fs::canonicalize(temp.path()).unwrap();
        let (root, outside) = (temp.join("work"), temp.join("outside"));
        let sources = linked_packages(&root, &outside);
        let (sender, events) = mpsc::channel::<notify::Result<Event>>();
        let mut watcher = native_watcher(sender).unwrap();
        watcher.watch(&root, RecursiveMode::Recursive).unwrap();
        // Before the edits: events arrive in order, so one seen through a link
        // would precede the last edit's.
        fs::write(outside.join("through-a-link.js"), "function out() {}\n").unwrap();
        for source in &sources {
            fs::read(root.join(source)).unwrap();
            fs::write(root.join(source), "function after() {}\n").unwrap();
        }
        let reported = |seen: &[Event], source: &Path| {
            seen.iter().any(|event| {
                event.kind == EventKind::Access(AccessKind::Close(AccessMode::Write))
                    && event.paths.contains(&root.join(source))
            })
        };
        let mut seen = Vec::new();
        crate::testing::wait_until("every package's edit at its own path", || {
            for event in events.try_iter() {
                let event = event.expect("a linked package is not a watcher error");
                assert!(
                    !matches!(event.kind, EventKind::Access(AccessKind::Open(_))),
                    "an opened file was reported: {event:?}"
                );
                for path in &event.paths {
                    let mut dirs = path
                        .ancestors()
                        .skip(1)
                        .filter(|dir| dir.starts_with(&root));
                    assert!(!dirs.any(Path::is_symlink), "reached by a link: {event:?}");
                }
                seen.push(event);
            }
            sources.iter().all(|source| reported(&seen, source))
        });
    }

    /// #1944: in linked packages the watcher stays healthy, and each edit arrives through
    /// it at its own path. Nothing here runs a periodic inventory.
    #[cfg(target_os = "linux")]
    #[test]
    fn edits_in_linked_packages_arrive_through_a_healthy_watcher() {
        let temp = tempfile::tempdir().unwrap();
        let temp = fs::canonicalize(temp.path()).unwrap();
        let root = temp.join("work");
        let sources = linked_packages(&root, &temp.join("outside"));
        let mut watch = native(&root);
        for source in &sources {
            fs::write(root.join(source), "function after() {}\n").unwrap();
        }
        crate::testing::wait_until("the edits in linked packages", || {
            let paths = watch.drain().paths;
            assert!(watch.watching(), "the watcher degraded");
            sources.iter().all(|source| paths.contains(source))
        });
    }

    /// #1944: a checkout whose root is a symbolic link, or lies below one, is still
    /// watched, with directories created later. This guards the root when links are not followed.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_root_reached_through_a_link_is_watched() {
        let temp = tempfile::tempdir().unwrap();
        let temp = fs::canonicalize(temp.path()).unwrap();
        fs::create_dir_all(temp.join("real/work/src")).unwrap();
        std::os::unix::fs::symlink(temp.join("real/work"), temp.join("root")).unwrap();
        std::os::unix::fs::symlink(temp.join("real"), temp.join("parent")).unwrap();
        for (index, root) in ["root", "parent/work"].iter().enumerate() {
            let root = temp.join(root);
            let mut watch = native(&root);
            let edited = PathBuf::from(format!("src/edited{index}.js"));
            fs::write(root.join(&edited), "function edited() {}\n").unwrap();
            crate::testing::wait_until("an edit below a linked root", || {
                watch.drain().paths.contains(&edited)
            });
            let new_dir = PathBuf::from(format!("new{index}"));
            fs::create_dir(root.join(&new_dir)).unwrap();
            // A file written before its new directory is watched is not reported: the
            // directory's own event covers it. Write until the watch is in place.
            let later = new_dir.join("later.js");
            crate::testing::wait_until("an edit in a new directory", || {
                fs::write(root.join(&later), "function later() {}\n").unwrap();
                watch.drain().paths.contains(&later)
            });
        }
    }

    const LIMIT_CHILD: &str = "TRELLIS_TEST_OPEN_FILE_LIMIT_CHILD";

    fn soft_open_files() -> libc::rlim_t {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
            0
        );
        limit.rlim_cur
    }

    /// Audit 3: the daemon raises a launchd-style soft `RLIMIT_NOFILE` of
    /// 256 (21 FSEvents stream roots under notify 9) to the target, never
    /// above the hard limit and never lowering it, and a native watcher then
    /// registers. Runs in a child process, because the limit is process-wide.
    #[test]
    fn the_daemon_raises_a_low_open_file_limit() {
        if std::env::var_os(LIMIT_CHILD).is_none() {
            let name = format!(
                "{}::the_daemon_raises_a_low_open_file_limit",
                module_path!().split_once("::").unwrap().1
            );
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &name, "--nocapture", "--test-threads=1"])
                .env(LIMIT_CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "the child ran no test"
            );
            return;
        }
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
            0
        );
        limit.rlim_cur = limit.rlim_max.min(256);
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
        let raised = raise_open_file_limit().unwrap();
        assert_eq!(raised, soft_open_files());
        assert_eq!(raised, OPEN_FILE_TARGET.min(limit.rlim_max));
        // At the target, every native watcher of a full daemon fits, with a
        // producer pickup watch per checkout besides.
        if raised == OPEN_FILE_TARGET {
            let roots = usize::try_from(raised / 12).unwrap();
            assert!(roots >= 2 * MAX_NATIVE_WATCHERS, "{roots} stream roots");
        }
        let temp = tempfile::tempdir().unwrap();
        let health = Arc::new(WatcherHealth::default());
        let watch = WatchSignals::construct_in(
            fs::canonicalize(temp.path()).unwrap(),
            true,
            Arc::clone(&health),
            Arc::new(NativeBudget::new(1)),
        );
        assert!(watch.watching() && !health.degraded());
        // Never lowered, including past the target (on macOS, FSEvents may
        // raise the soft limit again when its first stream starts).
        let after = soft_open_files();
        assert!(after >= raised);
        assert_eq!(raise_open_file_limit(), Some(after));
    }
}
