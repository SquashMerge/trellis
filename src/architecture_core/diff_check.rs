//! A core's whole-checkout `rules check` for a rules diff, kept with the core (#1536) as the
//! compact [`DiffFacts`] a diff reads, not the payload.
//!
//! A rules diff evaluates each side as `rules check` does (#1373). Evaluating a core reads no
//! index, so one core's evaluation under one rules file is the same whenever it runs. The
//! Architecture owner's app assignment (#1562) is that same evaluation of the whole checkout,
//! so the owner keeps it with each core it builds, and a diff of two owner cores, as a grade
//! hook's, evaluates neither. Any other core is evaluated once, by its first diff: a second
//! reader waits for it on its signal and takes its result.
use super::ArchitectureCore;
use crate::rules::DiffFacts;
use anyhow::Result;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How long a waiting reader sleeps on the signal before it runs its own check again: a
/// liveness backstop for the reader's deadline, not proof of completion.
const WAIT_SLICE: Duration = Duration::from_millis(50);

/// The kept evaluation, or the one running.
#[derive(Default)]
pub(super) struct KeptDiffCheck {
    state: Mutex<State>,
    done: Condvar,
    /// How often a rules diff evaluated this core, rather than take a kept evaluation.
    #[cfg(any(test, feature = "test-support"))]
    evaluations: std::sync::atomic::AtomicUsize,
}

#[derive(Default)]
enum State {
    /// Nothing kept, and nothing running.
    #[default]
    Idle,
    /// One reader is evaluating; the others wait for it.
    Running,
    /// The evaluation under the rules file whose content hash is the first field.
    Kept(String, Arc<DiffFacts>),
}

/// Ends a running evaluation on every exit, a failure or a panic included, so a waiting reader
/// evaluates on its own rather than waits for a result that will not come.
struct Running<'a> {
    kept: &'a KeptDiffCheck,
    result: Option<(String, Arc<DiffFacts>)>,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut state = self.kept.state.lock().unwrap_or_else(|e| e.into_inner());
        *state = match self.result.take() {
            Some((hash, value)) => State::Kept(hash, value),
            None => State::Idle,
        };
        drop(state);
        self.kept.done.notify_all();
    }
}

impl ArchitectureCore {
    /// This core's whole-checkout `rules check` for a rules diff under the rules file whose
    /// content hash is `rules_hash`, digested into the facts a diff reads: the kept one, the one another reader is running, waited for
    /// on its signal with `check` run between waits, or `evaluate`'s, which is kept. A failed
    /// evaluation keeps nothing. Only the newest rules file's evaluation is kept.
    pub(crate) fn diff_check<C: FnMut() -> Result<()> + Send>(
        &self,
        rules_hash: &str,
        check: &mut C,
        evaluate: impl FnOnce(&mut C) -> Result<DiffFacts>,
    ) -> Result<Arc<DiffFacts>> {
        let kept = &self.diff_check;
        let mut state = kept.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match &*state {
                State::Kept(hash, value) if hash == rules_hash => return Ok(value.clone()),
                State::Running => {
                    drop(state);
                    check()?;
                    state = kept.state.lock().unwrap_or_else(|e| e.into_inner());
                    if matches!(*state, State::Running) {
                        state = kept
                            .done
                            .wait_timeout(state, WAIT_SLICE)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                    }
                }
                State::Idle | State::Kept(..) => break,
            }
        }
        *state = State::Running;
        drop(state);
        let mut running = Running { kept, result: None };
        #[cfg(any(test, feature = "test-support"))]
        kept.evaluations
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let value = Arc::new(evaluate(check)?);
        running.result = Some((rules_hash.to_owned(), value.clone()));
        Ok(value)
    }

    /// Keep `value`, this core's whole-checkout `rules check` for a rules diff under the rules
    /// file whose content hash is `rules_hash`, digested, computed with its app assignment
    /// (#1562). While
    /// a diff is evaluating the core, its own result is kept when it ends instead.
    pub(crate) fn keep_diff_check(&self, rules_hash: &str, value: DiffFacts) {
        let mut state = self
            .diff_check
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !matches!(*state, State::Running) {
            *state = State::Kept(rules_hash.to_owned(), Arc::new(value));
        }
    }

    /// How often a rules diff evaluated this core, rather than take a kept evaluation.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn diff_check_evaluations_for_tests(&self) -> usize {
        self.diff_check
            .evaluations
            .load(std::sync::atomic::Ordering::Acquire)
    }
}
