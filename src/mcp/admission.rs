//! Shared owner of MCP call capacity. Only a connection's FIFO head can ask
//! for permits, and the owner grants both together or registers one wakeup.

use super::OpenedWorkspace;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

pub(super) const MAX_ACTIVE: usize = 8;
const MAX_WORKERS: usize = 16;
/// Per connection, at most 32 validated calls wait for both permits (Decision 0009 §7).
pub(super) const MAX_WAITING: usize = 32;
/// The stdio relay can forward enough calls to fill the active slots and the FIFO.
pub(crate) const MAX_OUTSTANDING: usize = MAX_ACTIVE + MAX_WAITING;
/// A call has 10 seconds from receipt of its complete frame to acquire both permits.
pub(crate) const QUEUE_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Default)]
pub(super) struct Owner {
    state: Mutex<State>,
    #[cfg(feature = "test-support")]
    workers_changed: std::sync::Condvar,
}

#[derive(Debug, Default)]
struct State {
    live: usize,
    next_connection: u64,
    connections: HashMap<u64, Slots>,
}

#[derive(Debug, Default)]
struct Slots {
    active: usize,
    waiting: Option<Waker>,
}

impl Owner {
    fn lock_state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn connect(self: &Arc<Self>) -> Arc<Connection> {
        let mut state = self.lock_state();
        let id = state.next_connection;
        state.next_connection += 1;
        state.connections.insert(id, Slots::default());
        Arc::new(Connection {
            owner: self.clone(),
            id,
        })
    }

    #[cfg(feature = "test-support")]
    pub(super) fn live(&self) -> usize {
        self.lock_state().live
    }

    #[cfg(feature = "test-support")]
    pub(super) fn await_idle(&self) {
        let (state, _) = self
            .workers_changed
            .wait_timeout_while(self.lock_state(), crate::testing::HANG_BACKSTOP, |state| {
                state.live != 0
            })
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(state.live, 0, "call workers did not exit");
        assert!(
            state.connections.is_empty(),
            "connection admission state survived teardown"
        );
    }
}

pub(super) struct Connection {
    owner: Arc<Owner>,
    id: u64,
}

impl Connection {
    pub(super) fn wait(
        self: &Arc<Self>,
        _workspace: &Arc<OpenedWorkspace>,
        accepted: Instant,
    ) -> Wait {
        Wait {
            connection: self.clone(),
            #[cfg(feature = "test-support")]
            workspace: _workspace.clone(),
            until: accepted + QUEUE_WAIT,
            registered: false,
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.owner.lock_state().connections.remove(&self.id);
    }
}

/// A waiting FIFO head owns its wake registration. A dropped head, including
/// a cancelled or disconnected call, removes it before the next head can poll.
pub(super) struct Wait {
    connection: Arc<Connection>,
    #[cfg(feature = "test-support")]
    workspace: Arc<OpenedWorkspace>,
    pub(super) until: Instant,
    registered: bool,
}

impl Future for Wait {
    type Output = Option<Admitted>;

    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // Test clock callbacks must not execute under the process-wide lock.
        #[cfg(feature = "test-support")]
        let injected_now = self
            .workspace
            .hooks
            .paused_clock_for_tests
            .as_ref()
            .map(|clock| clock());
        let connection = self.connection.clone();
        let mut state = connection.owner.lock_state();
        let State {
            live, connections, ..
        } = &mut *state;
        let slots = connections.get_mut(&connection.id).unwrap();
        // Sample the real clock at the grant to exclude time waiting for the lock
        // from the work budget and never grant on a stale queue-deadline check.
        #[cfg(feature = "test-support")]
        let now = injected_now.unwrap_or_else(Instant::now);
        #[cfg(not(feature = "test-support"))]
        let now = Instant::now();
        if now >= self.until {
            slots.waiting = None;
            self.registered = false;
            return Poll::Ready(None);
        }
        if slots.active >= MAX_ACTIVE || *live >= MAX_WORKERS {
            slots.waiting = Some(cx.waker().clone());
            self.registered = true;
            return Poll::Pending;
        }
        slots.waiting = None;
        self.registered = false;
        slots.active += 1;
        *live += 1;
        Poll::Ready(Some(Admitted {
            at: now,
            slot: ActiveSlot(connection.clone()),
            worker: WorkerPermit(connection.owner.clone()),
        }))
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        if self.registered {
            let mut state = self.connection.owner.lock_state();
            state
                .connections
                .get_mut(&self.connection.id)
                .unwrap()
                .waiting = None;
        }
    }
}

pub(super) struct Admitted {
    pub(super) at: Instant,
    pub(super) slot: ActiveSlot,
    pub(super) worker: WorkerPermit,
}

/// Held through the response or its suppression, even if the worker exits first.
pub(super) struct ActiveSlot(Arc<Connection>);

impl Drop for ActiveSlot {
    fn drop(&mut self) {
        let wake = {
            let mut state = self.0.owner.lock_state();
            let has_worker = state.live < MAX_WORKERS;
            let slots = state.connections.get_mut(&self.0.id).unwrap();
            slots.active -= 1;
            if has_worker {
                slots.waiting.take()
            } else {
                None
            }
        };
        if let Some(wake) = wake {
            wake.wake();
        }
    }
}

/// Held by the worker until it exits, even after a deadline or cancellation.
pub(super) struct WorkerPermit(Arc<Owner>);

impl Drop for WorkerPermit {
    fn drop(&mut self) {
        let ready: Vec<_> = {
            let mut state = self.0.lock_state();
            state.live -= 1;
            #[cfg(feature = "test-support")]
            self.0.workers_changed.notify_all();
            state
                .connections
                .values_mut()
                .filter(|slots| slots.active < MAX_ACTIVE)
                .filter_map(|slots| slots.waiting.take())
                .collect()
        };
        for wake in ready {
            wake.wake();
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Failure {
    QueueFull,
    RelayOutstandingLimit,
    WaitExpired,
    WorkerStart,
    Deadline,
}

impl Failure {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Deadline => "deadline_exceeded",
            _ => "too_many_requests",
        }
    }

    pub(super) fn message(self) -> Option<String> {
        match self {
            Self::QueueFull => Some(format!(
                "Too many queued tool calls on this connection (limit {MAX_WAITING})"
            )),
            Self::RelayOutstandingLimit => Some(format!(
                "Too many outstanding tool calls on this connection (limit {MAX_OUTSTANDING})"
            )),
            Self::WaitExpired => Some(format!(
                "Tool call exceeded the admission queue wait (limit {} seconds)",
                QUEUE_WAIT.as_secs()
            )),
            Self::WorkerStart => Some("Could not start a tool call worker; retry shortly".into()),
            Self::Deadline => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Wake;

    #[derive(Default)]
    struct WakeCount(AtomicUsize);

    impl Wake for WakeCount {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn admission_releases_permits_after_state_lock_is_poisoned() {
        let dir = tempfile::tempdir().unwrap();
        let identity =
            crate::store::topology::WorkspaceIdentity::discover(Some(dir.path()), dir.path())
                .unwrap();
        let workspace = Arc::new(OpenedWorkspace::new(identity));
        let owner = Arc::new(Owner::default());
        let connection = owner.connect();
        let waker = Waker::from(Arc::new(WakeCount::default()));
        let mut cx = Context::from_waker(&waker);
        let Poll::Ready(Some(grant)) =
            Pin::new(&mut connection.wait(&workspace, Instant::now())).poll(&mut cx)
        else {
            panic!("capacity should be available");
        };

        let panic = std::panic::catch_unwind(|| {
            let _state = owner.lock_state();
            panic!("poison the lock without modifying its state");
        });
        assert!(panic.is_err() && owner.state.is_poisoned());
        drop(grant);
        drop(connection);
        let state = owner.lock_state();
        assert_eq!(state.live, 0);
        assert!(state.connections.is_empty());
    }

    #[test]
    fn admission_dropped_future_unregisters_and_dropped_grant_releases_both_permits() {
        let dir = tempfile::tempdir().unwrap();
        let identity =
            crate::store::topology::WorkspaceIdentity::discover(Some(dir.path()), dir.path())
                .unwrap();
        let workspace = Arc::new(OpenedWorkspace::new(identity));
        let owner = Arc::new(Owner::default());
        let connection = owner.connect();
        let wake_count = Arc::new(WakeCount::default());
        let waker = Waker::from(wake_count.clone());
        let mut cx = Context::from_waker(&waker);
        let now = Instant::now();
        let mut grants = Vec::new();
        for _ in 0..MAX_ACTIVE {
            let Poll::Ready(Some(grant)) =
                Pin::new(&mut connection.wait(&workspace, now)).poll(&mut cx)
            else {
                panic!("capacity should be available");
            };
            grants.push(grant);
        }

        let mut abandoned = connection.wait(&workspace, now);
        assert!(Pin::new(&mut abandoned).poll(&mut cx).is_pending());
        drop(abandoned);
        drop(grants.pop());
        assert_eq!(wake_count.0.load(Ordering::Relaxed), 0);

        let mut next = connection.wait(&workspace, now);
        let Poll::Ready(Some(grant)) = Pin::new(&mut next).poll(&mut cx) else {
            panic!("dropping a grant must free both permits");
        };
        grants.push(grant);
        let mut racing = connection.wait(&workspace, now);
        assert!(Pin::new(&mut racing).poll(&mut cx).is_pending());
        drop(grants.pop()); // Race: it was woken, but drops before consuming the wake.
        assert_eq!(wake_count.0.load(Ordering::Relaxed), 1);
        drop(racing);
        drop(next);
        drop(grants);
        drop(connection);
        let state = owner.lock_state();
        assert_eq!(state.live, 0);
        assert!(state.connections.is_empty());
    }
}
