//! #1376 part 2: the owner's proposal slot. A read finds its proposal building, waits for it
//! outside any read, and then it and every retry read the one cached outcome, until the head
//! moves.
use super::*;
use crate::http::architecture::{ArchitectureBuilding, ProposalKey, ProposalRequest};
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;

const RULES: &str = "version = 1\n[layers.code]\norder = 1\npaths = [\"*.js\"]\n";
const EDIT: &str = "diff --git a/a.js b/a.js\n--- a/a.js\n+++ b/a.js\n@@ -1 +1 @@\n-function a() {}\n+function a() { return 1; }\n";
const CONFLICT: &str = "diff --git a/a.js b/a.js\n--- a/a.js\n+++ b/a.js\n@@ -1 +1 @@\n-function z() {}\n+function a() {}\n";

fn head(state: &DaemonState) -> IndexPin {
    state
        .store
        .evidence_response_daemon_local()
        .and_then(|response| response.selected_pin(None))
        .unwrap()
}

fn request(state: &DaemonState, patch: &str) -> Arc<ProposalRequest> {
    let config = crate::rules::load(std::path::Path::new(state.store.workspace_root()))
        .unwrap()
        .unwrap();
    let patch = crate::rules::parse_patch(patch, crate::rules::CLI_PATCH_BYTES).unwrap();
    Arc::new(ProposalRequest {
        key: ProposalKey {
            pin: head(state),
            rules_hash: Some(config.content_hash),
            digest: patch.digest.clone(),
        },
        patch: Arc::new(patch),
        rules: None,
    })
}

/// Counts the owner's proposal builds, and holds the first at `point` until the sender drops.
fn observe(
    state: &Arc<DaemonState>,
    point: &'static str,
) -> (Arc<AtomicUsize>, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let builds = Arc::new(AtomicUsize::new(0));
    let (entered, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let counted = builds.clone();
    state.set_architecture_hook_for_tests(Arc::new(move |at| {
        if at == "architecture_proposal_started" {
            counted.fetch_add(1, Ordering::AcqRel);
        }
        if at == point && counted.load(Ordering::Acquire) == 1 {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(crate::testing::HANG_BACKSTOP);
        }
    }));
    (builds, reached, release)
}

#[test]
fn a_proposal_is_building_then_its_one_cached_outcome_until_the_head_moves() {
    let (_tmp, store, state, _roots, _identity) =
        crate::http::exceptional_recovery_tests::fixture();
    let root = std::path::Path::new(store.workspace_root());
    std::fs::create_dir_all(root.join(".trellis")).unwrap();
    std::fs::write(root.join(".trellis/rules.toml"), RULES).unwrap();
    state.worker_step().unwrap();
    state.await_architecture_idle_for_tests();
    let (builds, reached, release) = observe(&state, "architecture_proposal_compute");
    let edit = request(&state, EDIT);
    let error = state
        .architecture_proposal(edit.clone(), Duration::ZERO, &mut || Ok(()))
        .err()
        .unwrap();
    let building = error
        .downcast_ref::<ArchitectureBuilding>()
        .expect("a proposal not yet built answers building");
    assert_eq!(building.proposal.as_deref(), Some(edit.key.digest.as_str()));
    assert_eq!(building.pin, edit.key.pin);
    reached
        .recv_timeout(crate::testing::HANG_BACKSTOP)
        .expect("the owner builds the proposal");
    // While it is held, a waiter that runs out of time still finds it building.
    assert!(
        state
            .architecture_still_building(building, Duration::from_millis(20), &mut || Ok(()))
            .is_some()
    );
    drop(release);
    // The finished outcome ends the wait, and the read admitted next answers from it.
    assert!(
        state
            .architecture_still_building(building, crate::testing::HANG_BACKSTOP, &mut || Ok(()))
            .is_none()
    );
    let first = state
        .architecture_proposal(edit.clone(), Duration::ZERO, &mut || Ok(()))
        .unwrap();
    assert_eq!(first.files.len(), 1);
    // A retry, or a later page, sends the same patch and reads the same core.
    let again = state
        .architecture_proposal(edit.clone(), Duration::ZERO, &mut || Ok(()))
        .unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(builds.load(Ordering::Acquire), 1);
    // A patch that does not apply is a kept, typed failure: one build answers every retry.
    let conflict = request(&state, CONFLICT);
    let failed = |state: &Arc<DaemonState>| {
        state
            .architecture_proposal(conflict.clone(), crate::testing::HANG_BACKSTOP, &mut || {
                Ok(())
            })
            .err()
            .unwrap()
            .to_string()
    };
    assert!(failed(&state).starts_with("patch_conflict: file section 1, hunk 1"));
    assert!(failed(&state).starts_with("patch_conflict"));
    assert_eq!(builds.load(Ordering::Acquire), 2);
    // A new head drops the slot: the old key is never answered again.
    std::fs::write(root.join("b.js"), "function b() {}\n").unwrap();
    store
        .enqueue_request(&crate::indexer::IndexOptions::new(root.to_owned()), None)
        .unwrap();
    state.worker_step().unwrap();
    state.await_architecture_idle_for_tests();
    assert_ne!(head(&state), edit.key.pin);
    let error = state
        .architecture_proposal(edit, Duration::ZERO, &mut || Ok(()))
        .err()
        .unwrap();
    assert!(
        error.downcast_ref::<ArchitectureBuilding>().is_some(),
        "{error}"
    );
    // The read of the new head's proposal builds it.
    let moved = state
        .architecture_proposal(
            request(&state, EDIT),
            crate::testing::HANG_BACKSTOP,
            &mut || Ok(()),
        )
        .unwrap();
    assert!(!Arc::ptr_eq(&first, &moved));
    assert_eq!(builds.load(Ordering::Acquire), 3);
}
