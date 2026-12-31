use super::*;
use crate::producer::TrustProfile;
use crate::producer::approval::ApprovalRequest;
use crate::producer::detect::Environment;
use crate::producer::plan::LimitsRequest;
use crate::producer::state::{DaemonIdentity, RunState};
use std::{collections::VecDeque, sync::Condvar};

const NOW_MS: u64 = 1_800_000_000_000;
const ALPHA: &str = "alpha";
const BETA: &str = "beta";

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn pin(revision: u64) -> IndexPin {
    IndexPin {
        index_generation: uuid::Uuid::from_u128(1),
        index_revision: revision,
    }
}

fn approval(producer: &str) -> Approval {
    Approval {
        producer: producer.to_owned(),
        trust_profile: TrustProfile::Trusted,
        request: ApprovalRequest {
            limits: LimitsRequest {
                timeout_secs: 1800,
                memory_mib: 8192,
            },
            executable: None,
            environment: Environment::default(),
        },
        template_sha256: "a".repeat(64),
        root_record_id: "record".into(),
        root_inode: 1,
        approved_at: 7,
    }
}

fn valid(producer: &str) -> ApprovalRead {
    ApprovalRead::Valid(Box::new(approval(producer)))
}

fn config(names: &[&str], quiet: u64, min_interval: u64) -> ConfigState {
    ConfigState::Valid(
        names
            .iter()
            .map(|name| {
                (
                    (*name).to_owned(),
                    AutoConfig {
                        enabled: true,
                        quiet: secs(quiet),
                        min_interval: secs(min_interval),
                        battery_gate: true,
                        load_gate: true,
                        ..AutoConfig::default()
                    },
                )
            })
            .collect(),
    )
}

fn head(native: &str, revision: u64, names: &[&str]) -> AutoRunHead {
    AutoRunHead {
        pin: pin(revision),
        native_revision_id: native.to_owned(),
        due: names
            .iter()
            .map(|name| ((*name).to_owned(), true))
            .collect(),
        deltas: BTreeMap::new(),
        full_runs: BTreeMap::new(),
    }
}

/// A state with `names` enabled (quiet 10 s, minimum interval 60 s), approved, and due at
/// head `h1`, first seen at `base`.
fn ready(names: &[&str], base: Instant) -> OwnerState {
    let mut state = OwnerState::seeded(BTreeMap::new(), NOW_MS, Intervals::default());
    state.first = false;
    state.config = config(names, 10, 60);
    state.approvals = names
        .iter()
        .map(|name| ((*name).to_owned(), valid(name)))
        .collect();
    state.set_head(head("h1", 1, names), base);
    state
}

fn live() -> Live {
    Live {
        phase_ready: true,
        intent_pending: false,
        slot: None,
        seen: 1,
    }
}

/// Decide `after` seconds past `base`, publishing like the loop does.
fn at(s: &mut OwnerState, live: &Live, base: Instant, after: u64) -> Decision {
    at_gated(s, live, base, after, &mut |_| None)
}

/// Like `at`, with `gate` deciding which producers a gate holds back.
fn at_gated(
    s: &mut OwnerState,
    live: &Live,
    base: Instant,
    after: u64,
    gate: &mut dyn FnMut(&str) -> Option<Gate>,
) -> Decision {
    let decision = decide(s, live, base + secs(after), NOW_MS + after * 1000, gate);
    s.apply_deferrals(&decision.deferrals);
    s.sync_due_since(&decision.statuses);
    decision
}

/// Probes that read nothing: no gate ever holds a run back.
struct NoProbes;

impl Probes for NoProbes {
    fn on_battery(&self) -> Option<bool> {
        None
    }

    fn load_saturated(&self) -> Option<bool> {
        None
    }
}

/// Make `producer` the launch in flight, as `spawn_run` does, decided at state version 0.
fn activate(s: &mut OwnerState, producer: &str, now_ms: u64) -> SupersedeToken {
    activate_at(s, producer, now_ms, 0)
}

/// Like `activate`, decided by a pass that read state version `decided_at`.
fn activate_at(s: &mut OwnerState, producer: &str, now_ms: u64, decided_at: u64) -> SupersedeToken {
    let token = SupersedeToken::default();
    let basis = s.head.as_ref().unwrap().native.clone();
    let approval = match s.approvals.get(producer) {
        Some(ApprovalRead::Valid(approval)) => {
            (approval.template_sha256.clone(), approval.approved_at)
        }
        _ => (String::new(), 0),
    };
    let prev_start = s.last_start.insert(producer.to_owned(), now_ms);
    s.active = Some(Active {
        producer: producer.to_owned(),
        basis,
        token: token.clone(),
        supersede_requested: false,
        prev_start,
        approval,
        decided_at,
    });
    token
}

fn tagged(producer: &str, token: &SupersedeToken, outcome: LaunchOutcome) -> Tagged {
    Tagged {
        producer: producer.to_owned(),
        token: token.clone(),
        outcome,
    }
}

fn finished(outcome: AutoOutcome) -> LaunchOutcome {
    LaunchOutcome::Finished {
        run_id: Some("run".into()),
        outcome,
    }
}

fn failed(code: &str, basis: &str) -> AutoOutcome {
    AutoOutcome::Failed {
        code: code.into(),
        basis: basis.into(),
    }
}

fn future_or_none(deadline: Option<Instant>, now: Instant) {
    assert!(
        deadline.is_none_or(|at| at > now),
        "{deadline:?} vs {now:?}"
    );
}

// --- decide() ---

/// A head where `producer`'s selection names a delta with `deltas` on a base that ended at
/// `ended_ms` (#1416), and no head change makes it due.
fn delta_head(producer: &str, deltas: i64, ended_ms: Option<u64>) -> AutoRunHead {
    let mut head = head("h1", 1, &[]);
    head.deltas.insert(
        producer.to_owned(),
        crate::store::DeltaReconcile {
            deltas_on_base: deltas,
            base_run: Some("0".repeat(32)),
            base_finished_at_ms: ended_ms,
        },
    );
    head
}

/// #1416 reconciliation: a selected delta's base is due a full run once it is 24 hours old,
/// with no head change; the owner wakes for that deadline, and the start is a full run.
#[test]
fn a_selected_delta_base_is_due_a_full_run_after_24_hours() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let day = crate::store::RECONCILE_BASE_AGE.as_secs();
    // The base ended 100 s before NOW_MS.
    s.set_head(delta_head(ALPHA, 1, Some(NOW_MS - 100_000)), base);
    let early = at(&mut s, &live(), base, 10);
    assert_eq!(early.action, Action::None);
    assert_eq!(early.statuses[ALPHA].state, AutoState::Idle);
    assert_eq!(early.next_deadline, Some(base + secs(day - 100)));
    assert!(!s.head.as_ref().unwrap().full_due(ALPHA, NOW_MS + 10_000));
    let due = at(&mut s, &live(), base, day - 100);
    assert_eq!(due.action, Action::Start(ALPHA.into()));
    assert!(
        s.head
            .as_ref()
            .unwrap()
            .full_due(ALPHA, NOW_MS + (day - 100) * 1000)
    );
}

/// #1416 reconciliation: 50 deltas on the base make a full run due; an unreadable base run
/// counts as old. Without a selected delta, a full selection is never due by age or count.
#[test]
fn delta_count_and_unknown_base_age_make_a_full_run_due() {
    let base = Instant::now();
    for (deltas, ended, due) in [
        (49, Some(NOW_MS), false),
        (50, Some(NOW_MS), true),
        (1, None, true),
    ] {
        let mut s = ready(&[ALPHA], base);
        s.set_head(delta_head(ALPHA, deltas, ended), base);
        let decision = at(&mut s, &live(), base, 10);
        let expected = if due {
            Action::Start(ALPHA.into())
        } else {
            Action::None
        };
        assert_eq!(
            decision.action, expected,
            "{deltas} deltas, ended {ended:?}"
        );
    }
    let mut s = ready(&[ALPHA], base);
    s.set_head(head("h1", 1, &[]), base);
    let decision = at(&mut s, &live(), base, 10 * 24 * 3600);
    assert_eq!(decision.action, Action::None);
    assert_eq!(decision.next_deadline, None);
}

// --- an import a manual run made (#1834) ---

/// `producer`'s selected full batch, written by run `run_id`.
fn full_run(producer: &str, run_id: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(producer.to_owned(), run_id.to_owned())])
}

/// `config` with `producer`'s resident server on.
fn resident_config(producer: &str, quiet: u64, min_interval: u64) -> ConfigState {
    let ConfigState::Valid(mut tables) = config(&[producer], quiet, min_interval) else {
        unreachable!()
    };
    tables.get_mut(producer).unwrap().resident = true;
    ConfigState::Valid(tables)
}

/// Sources where ALPHA, approved and with a resident server, is not due for an edit, and its
/// selection is a manual run's.
fn manual_sources() -> Arc<FakeSources> {
    let src = FakeSources::new(&[], resident_config(ALPHA, 10, 60));
    src.edit(|src| {
        src.approvals = BTreeMap::from([(ALPHA.to_owned(), valid(ALPHA))]);
        src.full_runs = full_run(ALPHA, "manual");
    });
    src
}

/// ALPHA approved, with a resident server, at a head no edit makes it due at, whose selection a
/// manual run imported.
fn after_manual_run(base: Instant) -> OwnerState {
    let mut s = ready(&[ALPHA], base);
    s.config = resident_config(ALPHA, 10, 60);
    let mut head = head("h1", 1, &[]);
    head.full_runs = full_run(ALPHA, "manual");
    s.set_head(head, base);
    s.refresh_follow_ups(&*manual_sources(), NOW_MS);
    s
}

#[test]
fn a_manual_import_is_due_a_resident_run_under_the_usual_quiet_time_and_gates() {
    let base = Instant::now();
    let mut s = after_manual_run(base);
    let early = at(&mut s, &live(), base, 9);
    assert_eq!(early.action, Action::None);
    assert_eq!(early.statuses[ALPHA].state, AutoState::Scheduled);
    let gated = at_gated(&mut s, &live(), base, 10, &mut |_| Some(Gate::Battery));
    assert_eq!(gated.action, Action::None);
    assert_eq!(gated.statuses[ALPHA].state, AutoState::Deferred);
    let mut s = after_manual_run(base);
    s.last_start.insert(ALPHA.into(), NOW_MS);
    assert_eq!(at(&mut s, &live(), base, 59).action, Action::None);
    assert_eq!(
        at(&mut s, &live(), base, 60).action,
        Action::Start(ALPHA.into())
    );
}

#[test]
fn a_manual_import_is_not_due_without_a_resident_server_or_an_approval() {
    let base = Instant::now();
    // Resident off, and an import that is not a manual run an automatic one would repeat: an
    // automatic run's, one with overrides, or one under another trust profile.
    let mut off = after_manual_run(base);
    off.config = config(&[ALPHA], 10, 60);
    let mut other = after_manual_run(base);
    let mut unchanged = head("h1", 2, &[]);
    unchanged.full_runs = full_run(ALPHA, "auto");
    other.set_head(unchanged, base);
    other.refresh_follow_ups(&*manual_sources(), NOW_MS);
    for s in [&mut off, &mut other] {
        let decision = at(s, &live(), base, 3600);
        assert_eq!(decision.action, Action::None);
        assert_eq!(decision.statuses[ALPHA].state, AutoState::Idle);
        assert_eq!(decision.next_deadline, None);
    }
    let mut unapproved = after_manual_run(base);
    unapproved
        .approvals
        .insert(ALPHA.into(), ApprovalRead::Absent);
    let decision = at(&mut unapproved, &live(), base, 3600);
    assert_eq!(decision.action, Action::None);
    assert_eq!(decision.statuses[ALPHA].state, AutoState::NeedsApproval);
}

/// A failed follow-up stays visible as `failed` and never starts again at that head, before or
/// after a restart; its manual import is current, so the failure is no re-import reason. The
/// same failure of a run the head needed is one.
#[test]
fn a_failed_follow_up_is_shown_and_not_retried_at_its_head() {
    let base = Instant::now();
    let failure = Failure {
        code: "timed_out".into(),
        basis: "h1".into(),
    };
    let mut s = after_manual_run(base);
    s.last_failure.insert(ALPHA.into(), failure.clone());
    let mut restarted = OwnerState::seeded(
        BTreeMap::from([(
            ALPHA.to_owned(),
            Seed {
                run_id: "run".into(),
                created_at: NOW_MS,
                failure: Some(failure.clone()),
                fell_back: None,
            },
        )]),
        NOW_MS,
        Intervals::default(),
    );
    let fresh = after_manual_run(base);
    restarted.config = fresh.config;
    restarted.approvals = fresh.approvals;
    restarted.head = fresh.head;
    for s in [&mut s, &mut restarted] {
        let decision = at(s, &live(), base, 24 * 3600);
        assert_eq!(decision.action, Action::None);
        let status = &decision.statuses[ALPHA];
        assert_eq!(status.state, AutoState::Failed);
        assert_eq!(
            status.reason.as_deref(),
            Some("automatic re-run failed: timed_out")
        );
        assert!(status.evidence_current);
    }
    let mut needed = ready(&[ALPHA], base);
    needed.last_failure.insert(ALPHA.into(), failure);
    let status = &at(&mut needed, &live(), base, 3600).statuses[ALPHA];
    assert_eq!(status.state, AutoState::Failed);
    assert!(!status.evidence_current);
}

/// Only a failure of a run the evidence needs is a language's re-import reason; a scheduled
/// follow-up still says catching up.
#[test]
fn a_failed_follow_up_labels_no_language() {
    let label = |state, evidence_current| {
        let owner = AutoRunOwner::default();
        let mut status = AutoRunStatus::bare(true, state, Some("why".into()));
        status.evidence_current = evidence_current;
        owner
            .published
            .lock()
            .unwrap()
            .statuses
            .insert("rust-analyzer".into(), status);
        (owner.labels(), owner.attention().len())
    };
    let (labels, attention) = label(AutoState::Failed, true);
    assert_eq!(labels, crate::store::AutoRunLabels::default());
    assert_eq!(attention, 1, "the failure still needs the owner");
    assert_eq!(label(AutoState::Failed, false).0.failed["rust"], "why");
    assert!(
        label(AutoState::Scheduled, true)
            .0
            .catching_up
            .contains("rust")
    );
}

#[test]
fn starts_only_after_quiet_period() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let early = at(&mut s, &live(), base, 9);
    assert_eq!(early.action, Action::None);
    assert_eq!(early.statuses[ALPHA].state, AutoState::Scheduled);
    assert_eq!(early.next_deadline, Some(base + secs(10)));
    assert_eq!(
        early.statuses[ALPHA].next_earliest_start,
        Some(NOW_MS + 10_000)
    );
    assert_eq!(
        at(&mut s, &live(), base, 10).action,
        Action::Start(ALPHA.into())
    );
}

#[test]
fn pending_intent_defers_start() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let pending = Live {
        intent_pending: true,
        ..live()
    };
    assert_eq!(at(&mut s, &pending, base, 20).action, Action::None);
    assert_eq!(
        at(&mut s, &live(), base, 20).action,
        Action::Start(ALPHA.into())
    );
}

#[test]
fn min_interval_since_last_auto_start() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    s.last_start.insert(ALPHA.into(), NOW_MS - 30_000);
    let early = at(&mut s, &live(), base, 20);
    assert_eq!(early.action, Action::None);
    assert_eq!(
        early.statuses[ALPHA].next_earliest_start,
        Some(NOW_MS + 30_000)
    );
    assert_eq!(early.next_deadline, Some(base + secs(30)));
    assert_eq!(
        at(&mut s, &live(), base, 30).action,
        Action::Start(ALPHA.into())
    );
}

#[test]
fn burst_of_heads_gives_one_start() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    for (second, native) in [(2, "h2"), (4, "h3"), (6, "h4")] {
        s.set_head(head(native, second, &[ALPHA]), base + secs(second));
        assert_eq!(at(&mut s, &live(), base, second).action, Action::None);
    }
    // Quiet runs from the last head, not the first.
    assert_eq!(at(&mut s, &live(), base, 15).action, Action::None);
    assert_eq!(
        at(&mut s, &live(), base, 16).action,
        Action::Start(ALPHA.into())
    );
}

#[test]
fn oldest_due_first_one_at_a_time() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA, BETA], base);
    s.due_since.insert(ALPHA.into(), 200);
    s.due_since.insert(BETA.into(), 100);
    assert_eq!(
        at(&mut s, &live(), base, 20).action,
        Action::Start(BETA.into())
    );
    activate(&mut s, BETA, NOW_MS + 20_000);
    let next = at(&mut s, &live(), base, 20);
    assert_eq!(next.action, Action::None);
    assert_eq!(next.statuses[BETA].state, AutoState::Running);
    assert_eq!(next.statuses[ALPHA].state, AutoState::Scheduled);
}

#[test]
fn gated_candidate_defers_and_rechecks_at_backstop() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let mut asked = 0;
    let held = at_gated(&mut s, &live(), base, 20, &mut |_| {
        asked += 1;
        Some(Gate::Load)
    });
    assert_eq!(held.action, Action::None);
    assert_eq!(asked, 1);
    // Inside the backstop the gate is not asked again, and the producer stays deferred.
    let waiting = at_gated(&mut s, &live(), base, 50, &mut |_| {
        asked += 1;
        None
    });
    assert_eq!(waiting.action, Action::None);
    assert_eq!(waiting.statuses[ALPHA].state, AutoState::Deferred);
    assert_eq!(asked, 1);
    // At the backstop it is a candidate again, and a gate that still holds defers it afresh.
    let again = at_gated(&mut s, &live(), base, 80, &mut |_| {
        asked += 1;
        Some(Gate::Battery)
    });
    assert_eq!(asked, 2);
    assert_eq!(again.statuses[ALPHA].state, AutoState::Deferred);
    assert_eq!(
        again.statuses[ALPHA].reason.as_deref(),
        Some("deferred: battery")
    );
    let cleared = at_gated(&mut s, &live(), base, 140, &mut |_| None);
    assert_eq!(cleared.action, Action::Start(ALPHA.into()));
}

#[test]
fn ungated_second_candidate_starts() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA, BETA], base);
    s.due_since.insert(ALPHA.into(), 100);
    s.due_since.insert(BETA.into(), 200);
    let mut asked = Vec::new();
    let decision = at_gated(&mut s, &live(), base, 20, &mut |producer| {
        asked.push(producer.to_owned());
        (producer == ALPHA).then_some(Gate::Battery)
    });
    assert_eq!(asked, [ALPHA, BETA]);
    assert_eq!(decision.action, Action::Start(BETA.into()));
    assert_eq!(decision.deferrals.len(), 1);
    assert_eq!(decision.statuses[ALPHA].state, AutoState::Deferred);
    assert_eq!(decision.statuses[BETA].state, AutoState::Scheduled);
}

#[test]
fn new_deferral_publishes_deferred_with_deadline_same_pass() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let decision = at_gated(&mut s, &live(), base, 20, &mut |_| Some(Gate::Battery));
    let status = &decision.statuses[ALPHA];
    assert_eq!(status.state, AutoState::Deferred);
    assert_eq!(status.reason.as_deref(), Some("deferred: battery"));
    assert_eq!(status.next_earliest_start, Some(NOW_MS + 80_000));
    assert!(status.due_since.is_some());
    assert_eq!(decision.next_deadline, Some(base + secs(80)));
    assert_eq!(
        decision.deferrals,
        [(ALPHA.to_owned(), Gate::Battery, base + secs(80))]
    );
}

#[test]
fn a_blocked_start_asks_no_gate() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let manual = Live {
        slot: Some(RunOrigin::Manual),
        ..live()
    };
    let decision = at_gated(&mut s, &manual, base, 20, &mut |_| {
        panic!("a producer that cannot start is not gated")
    });
    assert!(decision.deferrals.is_empty());
}

#[test]
fn manual_run_active_defers() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let manual = Live {
        slot: Some(RunOrigin::Manual),
        ..live()
    };
    assert_eq!(at(&mut s, &manual, base, 20).action, Action::None);
}

#[test]
fn manual_active_has_no_past_deadline() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let manual = Live {
        slot: Some(RunOrigin::Manual),
        ..live()
    };
    let decision = at(&mut s, &manual, base, 20);
    assert_eq!(decision.next_deadline, None);
}

#[test]
fn blocked_by_intent_has_no_past_deadline() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    s.last_start.insert(ALPHA.into(), NOW_MS - 120_000);
    let pending = Live {
        intent_pending: true,
        ..live()
    };
    let decision = at(&mut s, &pending, base, 20);
    assert_eq!(decision.action, Action::None);
    assert_eq!(decision.next_deadline, None);
}

#[test]
fn intent_drain_starts_without_deadline() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let decision = at(&mut s, &live(), base, 20);
    assert_eq!(decision.action, Action::Start(ALPHA.into()));
    assert_eq!(decision.next_deadline, None);
}

#[test]
fn own_run_pre_install_blocks_second_start() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA, BETA], base);
    activate(&mut s, ALPHA, NOW_MS + 20_000);
    // The slot is still empty: the run has not installed, or has just released it.
    let decision = at(&mut s, &live(), base, 20);
    assert_eq!(decision.action, Action::None);
    future_or_none(decision.next_deadline, base + secs(20));
}

#[test]
fn own_run_with_second_due_has_no_past_deadline() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA, BETA], base);
    s.last_start.insert(BETA.into(), NOW_MS - 1000);
    activate(&mut s, ALPHA, NOW_MS + 20_000);
    let decision = at(&mut s, &live(), base, 20);
    future_or_none(decision.next_deadline, base + secs(20));
}

#[test]
fn outcome_for_other_producer_or_token_is_ignored() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA, BETA], base);
    let token = activate(&mut s, ALPHA, NOW_MS + 20_000);
    let outcome = || finished(AutoOutcome::Imported);
    assert!(!s.apply(tagged(BETA, &token, outcome()), 1, base));
    assert!(!s.apply(
        tagged(ALPHA, &SupersedeToken::default(), outcome()),
        1,
        base
    ));
    assert!(s.active.is_some());
    assert!(s.apply(tagged(ALPHA, &token, outcome()), 1, base));
    assert!(s.active.is_none());
    // Nothing is in flight now: a late outcome changes nothing.
    assert!(!s.apply(tagged(ALPHA, &token, outcome()), 1, base));
}

#[test]
fn head_moved_and_slot_busy_do_not_count_as_starts() {
    let base = Instant::now();
    for outcome in [
        LaunchOutcome::HeadMoved,
        LaunchOutcome::SlotBusy,
        LaunchOutcome::NotReady,
    ] {
        let mut s = ready(&[ALPHA], base);
        let token = activate_at(&mut s, ALPHA, NOW_MS + 20_000, 2);
        assert!(s.apply(tagged(ALPHA, &token, outcome), 3, base));
        assert_eq!(s.last_start.get(ALPHA), None);
        assert!(s.hold.is_some());
    }
    let mut s = ready(&[ALPHA], base);
    s.last_start.insert(ALPHA.into(), NOW_MS - 90_000);
    let token = activate(&mut s, ALPHA, NOW_MS + 20_000);
    assert!(s.apply(tagged(ALPHA, &token, LaunchOutcome::SlotBusy), 3, base));
    assert_eq!(s.last_start[ALPHA], NOW_MS - 90_000);
}

#[test]
fn not_ready_has_no_past_deadline() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let token = activate(&mut s, ALPHA, NOW_MS + 20_000);
    s.apply(
        tagged(ALPHA, &token, LaunchOutcome::NotReady),
        1,
        base + secs(20),
    );
    let held = at(&mut s, &live(), base, 20);
    assert_eq!(held.action, Action::None);
    assert_eq!(held.next_deadline, Some(base + secs(20) + BACKSTOP));
    let not_ready = Live {
        phase_ready: false,
        seen: 2,
        ..live()
    };
    assert_eq!(at(&mut s, &not_ready, base, 21).next_deadline, None);
}

#[test]
fn hold_after_slot_busy_lifts_on_next_signal_or_backstop() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    // Decided at 4; the outcome's own wake makes 5.
    let token = activate_at(&mut s, ALPHA, NOW_MS + 20_000, 4);
    s.apply(
        tagged(ALPHA, &token, LaunchOutcome::SlotBusy),
        5,
        base + secs(20),
    );
    let same_signal = Live { seen: 5, ..live() };
    assert_eq!(at(&mut s, &same_signal, base, 21).action, Action::None);
    let newer = Live { seen: 6, ..live() };
    assert_eq!(
        at(&mut s, &newer, base, 21).action,
        Action::Start(ALPHA.into())
    );
    let after = 20 + BACKSTOP.as_secs();
    assert_eq!(
        at(&mut s, &same_signal, base, after).action,
        Action::Start(ALPHA.into())
    );
}

#[test]
fn a_hold_consumed_before_its_own_wake_lasts_through_that_wake() {
    let base = Instant::now();
    for outcome in held_outcomes() {
        let mut s = ready(&[ALPHA], base);
        // Decided at 4 and consumed at 4: the outcome's own wake (5) has not landed yet.
        let token = activate_at(&mut s, ALPHA, NOW_MS + 20_000, 4);
        assert!(s.apply(tagged(ALPHA, &token, outcome.clone()), 4, base + secs(20)));
        for seen in [4, 5] {
            let held = at(&mut s, &Live { seen, ..live() }, base, 20);
            assert_eq!(held.action, Action::None, "{outcome:?} at {seen}");
            assert_eq!(held.next_deadline, Some(base + secs(20) + BACKSTOP));
        }
        assert_eq!(
            at(&mut s, &Live { seen: 6, ..live() }, base, 20).action,
            Action::Start(ALPHA.into()),
            "{outcome:?}"
        );
    }
}

#[test]
fn a_signal_the_launch_decision_did_not_see_releases_every_hold() {
    let base = Instant::now();
    for outcome in held_outcomes() {
        let mut s = ready(&[ALPHA], base);
        // Decided at 4; a publication (5) and the outcome's own wake (6) land before the consume.
        let token = activate_at(&mut s, ALPHA, NOW_MS + 20_000, 4);
        assert!(s.apply(tagged(ALPHA, &token, outcome.clone()), 6, base + secs(20)));
        assert!(s.hold.is_none(), "{outcome:?}");
        assert_eq!(
            at(&mut s, &Live { seen: 6, ..live() }, base, 20).action,
            Action::Start(ALPHA.into()),
            "{outcome:?}"
        );
    }
}

#[test]
fn semantic_only_pin_move_is_not_a_head_change() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let seen_at = s.head.as_ref().unwrap().seen_at;
    let token = activate(&mut s, ALPHA, NOW_MS + 20_000);
    s.set_head(head("h1", 2, &[ALPHA]), base + secs(5));
    assert_eq!(s.head.as_ref().unwrap().seen_at, seen_at);
    assert_eq!(s.pin, Some(pin(2)));
    assert_eq!(at(&mut s, &live(), base, 6).action, Action::None);
    s.set_head(head("h2", 3, &[ALPHA]), base + secs(7));
    assert_eq!(at(&mut s, &live(), base, 7).action, Action::Supersede);
    drop(token);
}

#[test]
fn not_ready_drops_schedule() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    assert_eq!(
        at(&mut s, &live(), base, 1).statuses[ALPHA].due_since,
        Some(NOW_MS + 1000)
    );
    let not_ready = Live {
        phase_ready: false,
        ..live()
    };
    let idle = at(&mut s, &not_ready, base, 2);
    let status = &idle.statuses[ALPHA];
    assert_eq!(status.state, AutoState::Idle);
    assert_eq!(status.reason.as_deref(), Some("runtime not ready"));
    assert_eq!(status.due_since, None);
    assert_eq!(idle.action, Action::None);
    assert!(!s.due_since.contains_key(ALPHA));
    // Ready again: a new schedule, with a new dueSince.
    assert_eq!(
        at(&mut s, &live(), base, 3).statuses[ALPHA].due_since,
        Some(NOW_MS + 3000)
    );
}

#[test]
fn status_rows_off_invalid_and_needs_approval() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    s.approvals.insert(ALPHA.into(), ApprovalRead::Absent);
    let status = at(&mut s, &live(), base, 1).statuses[ALPHA].clone();
    assert_eq!(status.state, AutoState::NeedsApproval);
    assert_eq!(status.reason.as_deref(), Some("no approval record"));
    assert_eq!(at(&mut s, &live(), base, 1).action, Action::None);

    s.approvals.insert(ALPHA.into(), valid(ALPHA));
    s.template_refused.insert(ALPHA.into(), ("a".repeat(64), 7));
    let status = at(&mut s, &live(), base, 1).statuses[ALPHA].clone();
    assert_eq!(status.reason.as_deref(), Some("approval template changed"));
    // A newer manual run rewrote the record: the refusal no longer applies.
    let mut renewed = approval(ALPHA);
    renewed.approved_at = 8;
    s.approvals
        .insert(ALPHA.into(), ApprovalRead::Valid(Box::new(renewed)));
    assert_eq!(
        at(&mut s, &live(), base, 1).statuses[ALPHA].state,
        AutoState::Scheduled
    );

    s.config = ConfigState::Invalid("producers.toml syntax error");
    let decision = at(&mut s, &live(), base, 1);
    assert!(decision.statuses.is_empty());
    assert_eq!(decision.fallback.state, AutoState::InvalidConfig);
    assert_eq!(
        decision.fallback.reason.as_deref(),
        Some("producers.toml syntax error")
    );
    s.config = ConfigState::Missing;
    assert_eq!(at(&mut s, &live(), base, 1).fallback.state, AutoState::Off);
}

/// While a run is active no start is possible, so no gate is consulted for a due producer.
#[test]
fn an_active_run_asks_no_gate() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA, BETA], base);
    activate(&mut s, ALPHA, NOW_MS);
    let decision = at_gated(&mut s, &live(), base, 20, &mut |_| {
        panic!("a gate is never consulted during a run")
    });
    assert!(decision.deferrals.is_empty());
    assert_eq!(decision.action, Action::None);
}

#[test]
fn newer_head_while_running_supersedes_until_requested() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    activate(&mut s, ALPHA, NOW_MS);
    assert_eq!(at(&mut s, &live(), base, 1).action, Action::None);
    s.set_head(head("h2", 2, &[ALPHA]), base + secs(2));
    assert_eq!(at(&mut s, &live(), base, 2).action, Action::Supersede);
    s.active.as_mut().unwrap().supersede_requested = true;
    assert_eq!(at(&mut s, &live(), base, 3).action, Action::None);
}

/// A producer that left the evaluated set loses its schedule date: when it returns it is a new
/// entry, not the old one (and not first in line by an old date).
#[test]
fn due_since_is_fresh_after_the_producer_returns() {
    let base = Instant::now();
    type Drop = fn(&mut OwnerState);
    let drops: [(&str, Drop); 3] = [
        ("invalid", |s| {
            s.config = ConfigState::Invalid("producers.toml syntax error")
        }),
        ("missing", |s| s.config = ConfigState::Missing),
        ("table removed", |s| s.config = config(&[BETA], 10, 60)),
    ];
    for (name, drop_producer) in drops {
        let mut s = ready(&[ALPHA, BETA], base);
        let first = at(&mut s, &live(), base, 1);
        assert_eq!(
            first.statuses[ALPHA].due_since,
            Some(NOW_MS + 1000),
            "{name}"
        );
        drop_producer(&mut s);
        let gone = at(&mut s, &live(), base, 2);
        assert!(
            gone.statuses
                .get(ALPHA)
                .is_none_or(|status| status.due_since.is_none()),
            "{name}"
        );
        assert!(!s.due_since.contains_key(ALPHA), "{name}");
        s.config = config(&[ALPHA, BETA], 10, 60);
        let back = at(&mut s, &live(), base, 5);
        assert_eq!(
            back.statuses[ALPHA].due_since,
            Some(NOW_MS + 5000),
            "{name}"
        );
    }
}

// --- failure handling and seeding ---

#[test]
fn failure_blocks_until_head_moves_and_interval_passes() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    s.last_start.insert(ALPHA.into(), NOW_MS - 1000);
    s.last_failure.insert(
        ALPHA.into(),
        Failure {
            code: "producer_failed".into(),
            basis: "h1".into(),
        },
    );
    // Same head: failed, however long it has been.
    let stuck = at(&mut s, &live(), base, 3600);
    assert_eq!(stuck.action, Action::None);
    assert_eq!(stuck.statuses[ALPHA].state, AutoState::Failed);
    assert_eq!(
        stuck.statuses[ALPHA].reason.as_deref(),
        Some("automatic re-run failed: producer_failed")
    );
    assert_eq!(stuck.next_deadline, None);
    // A new head ends the failure, but the minimum interval still holds.
    s.set_head(head("h2", 2, &[ALPHA]), base + secs(5));
    assert_eq!(at(&mut s, &live(), base, 30).action, Action::None);
    assert_eq!(at(&mut s, &live(), base, 58).action, Action::None);
    assert_eq!(
        at(&mut s, &live(), base, 59).action,
        Action::Start(ALPHA.into())
    );
}

#[test]
fn superseded_and_preempted_are_not_failures() {
    let base = Instant::now();
    for outcome in [AutoOutcome::Superseded, AutoOutcome::Preempted] {
        let mut s = ready(&[ALPHA], base);
        let token = activate(&mut s, ALPHA, NOW_MS);
        assert!(s.apply(tagged(ALPHA, &token, finished(outcome)), 1, base));
        assert!(s.last_failure.is_empty());
        assert_eq!(s.last_run_id[ALPHA], "run");
        assert_eq!(s.last_start[ALPHA], NOW_MS);
    }
}

/// A run whose head moved is started again after an undone edit brought the head back to the
/// run's revision, once the usual waits are over, before and after a restart (#2092).
#[test]
fn a_changed_head_does_not_block_its_old_revision() {
    let base = Instant::now();
    let code = "stale_basis: head revision changed";
    let ended = run_ended(
        &serde_json::json!({
            "runId": "run",
            "outcome": "stale_basis",
            "errorCode": code,
            "sourceRevision": "h1",
        }),
        "h1",
    );
    let mut s = ready(&[ALPHA], base);
    let token = activate(&mut s, ALPHA, NOW_MS);
    s.set_head(head("h2", 2, &[ALPHA]), base);
    s.apply(tagged(ALPHA, &token, ended), 1, base);
    s.set_head(head("h1", 3, &[ALPHA]), base + secs(5));

    let seeds = seed_from(&[record(
        "run",
        ALPHA,
        RunOrigin::Auto,
        NOW_MS,
        RunState::Failed,
        Some("stale_basis"),
        Some(code),
    )]);
    let mut restarted = OwnerState::seeded(seeds, NOW_MS, Intervals::default());
    let fresh = ready(&[ALPHA], base);
    restarted.first = false;
    restarted.config = fresh.config;
    restarted.approvals = fresh.approvals;
    restarted.set_head(head("rev-run", 3, &[ALPHA]), base + secs(5));

    for s in [&mut s, &mut restarted] {
        let waiting = at(s, &live(), base, 59);
        assert_eq!(waiting.action, Action::None, "the minimum interval holds");
        assert_eq!(waiting.statuses[ALPHA].state, AutoState::Scheduled);
        assert_eq!(at(s, &live(), base, 60).action, Action::Start(ALPHA.into()));
    }
}

/// The same when the owner never read the head that ended the run, because an undo was published
/// before it looked: the quiet period starts when the run ends, though the minimum interval is
/// over. An earlier head it did read, and asked the run to stop for, changes nothing.
#[test]
fn an_unseen_changed_head_still_waits_for_quiet() {
    for earlier_head in [false, true] {
        let base = Instant::now();
        let mut s = ready(&[ALPHA], base);
        let token = activate(&mut s, ALPHA, NOW_MS);
        if earlier_head {
            s.set_head(head("h2", 2, &[ALPHA]), base + secs(10));
            assert_eq!(at(&mut s, &live(), base, 10).action, Action::Supersede);
            s.active.as_mut().unwrap().supersede_requested = true;
            s.set_head(head("h1", 3, &[ALPHA]), base + secs(11));
        }
        let ended = run_ended(
            &serde_json::json!({
                "runId": "run",
                "outcome": "stale_basis",
                "errorCode": HEAD_CHANGED,
                "sourceRevision": "h1",
            }),
            "h1",
        );
        s.apply(tagged(ALPHA, &token, ended), 1, base + secs(210));
        s.set_head(head("h1", 5, &[ALPHA]), base + secs(211));
        let waiting = at(&mut s, &live(), base, 219);
        assert_eq!(waiting.action, Action::None, "the quiet period holds");
        assert_eq!(waiting.statuses[ALPHA].state, AutoState::Scheduled);
        assert_eq!(
            at(&mut s, &live(), base, 220).action,
            Action::Start(ALPHA.into())
        );
    }
}

#[test]
fn failure_is_cleared_only_by_an_import() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let token = activate(&mut s, ALPHA, NOW_MS);
    s.apply(
        tagged(ALPHA, &token, finished(failed("timed_out", "h1"))),
        1,
        base,
    );
    assert_eq!(s.last_failure[ALPHA].code, "timed_out");
    let token = activate(&mut s, ALPHA, NOW_MS);
    s.apply(
        tagged(ALPHA, &token, finished(AutoOutcome::Superseded)),
        1,
        base,
    );
    assert_eq!(s.last_failure[ALPHA].code, "timed_out");
    let token = activate(&mut s, ALPHA, NOW_MS);
    s.apply(
        tagged(ALPHA, &token, finished(AutoOutcome::Imported)),
        1,
        base,
    );
    assert!(s.last_failure.is_empty());
}

#[test]
fn needs_approval_outcome_records_the_refused_template() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let token = activate(&mut s, ALPHA, NOW_MS);
    s.apply(tagged(ALPHA, &token, LaunchOutcome::NeedsApproval), 1, base);
    assert_eq!(s.template_refused[ALPHA], ("a".repeat(64), 7));
    assert_eq!(s.last_start.get(ALPHA), None);
    let decision = at(&mut s, &live(), base, 30);
    assert_eq!(decision.statuses[ALPHA].state, AutoState::NeedsApproval);
}

#[test]
fn sd8_code_extraction() {
    assert_eq!(failure_code("producer_failed: exit 1"), "producer_failed");
    assert_eq!(failure_code("timed_out"), "timed_out");
    assert_eq!(failure_code("cancelled"), "cancelled");
    for bad in [
        "",
        ": no code",
        "Producer-Failed: x",
        "has space: x",
        "a1: x",
    ] {
        assert_eq!(failure_code(bad), "internal_error", "{bad:?}");
    }
    assert_eq!(failure_code(&"a".repeat(64)), "a".repeat(64));
    assert_eq!(failure_code(&"a".repeat(65)), "internal_error");
}

#[test]
fn failure_outcomes_follow_sd6() {
    for (outcome, code, failure) in [
        ("imported", None, false),
        ("cancelled", Some("cancelled: superseded"), false),
        ("cancelled", Some("cancelled: preempted"), false),
        (
            "root_changed",
            Some("root_changed: captured root lost"),
            false,
        ),
        ("abandoned", Some("abandoned"), false),
        (
            "abandoned",
            Some("abandoned: producer termination unestablished"),
            false,
        ),
        ("cancelled", Some("cancelled"), true),
        ("producer_failed", Some("producer_failed: exit 1"), true),
        ("timed_out", None, true),
        // The head has already changed; the checkout differing from it is still a failure.
        (
            "stale_basis",
            Some("stale_basis: head revision changed"),
            false,
        ),
        (
            "stale_basis",
            Some("stale_basis: the checkout changed during the run"),
            true,
        ),
        // Contention is held, never a failure (owner ruling 2026-11-18, #1216).
        ("import_failed", Some("storage_busy: x"), false),
        (
            "producer_failed",
            Some("storage_busy: SQLite lock contention"),
            false,
        ),
        (
            "producer_failed",
            Some("rebuild_in_progress: a publication of 3 documents has locked the index"),
            false,
        ),
        ("import_failed", Some("storage_full: disk is full"), true),
        (
            "producer_failed",
            Some("index_not_ready: checkout is still starting"),
            true,
        ),
    ] {
        assert_eq!(
            is_failure(Some(outcome), code),
            failure,
            "{outcome} {code:?}"
        );
    }
}

#[test]
fn contention_codes_are_storage_busy_and_rebuild_in_progress() {
    for code in [
        "storage_busy",
        "storage_busy: SQLite lock contention",
        "rebuild_in_progress",
        "rebuild_in_progress: retry after it commits",
    ] {
        assert!(is_contention(code), "{code}");
    }
    for code in [
        "",
        "index_not_ready: x",
        "storage_full: x",
        "producer_busy: x",
        "producer_failed: storage_busy",
        "storage_busy_extra: x",
    ] {
        assert!(!is_contention(code), "{code}");
    }
}

#[test]
fn a_contended_launch_or_run_is_held_not_failed() {
    // The dogfood case: plan preparation met a spilled publication.
    let index_held = "rebuild_in_progress: a publication of 9 documents has locked the index";
    assert_eq!(
        launch_error(index_held, "h1"),
        LaunchOutcome::Contended { run_id: None }
    );
    assert_eq!(
        launch_error("storage_busy: SQLite lock contention", "h1"),
        LaunchOutcome::Contended { run_id: None }
    );
    assert_eq!(
        launch_error("index_not_ready: checkout is still starting", "h1"),
        LaunchOutcome::Finished {
            run_id: None,
            outcome: failed("index_not_ready", "h1"),
        }
    );
    let reply = |outcome: &str, code: Option<&str>| {
        serde_json::json!({
            "runId": "r1",
            "outcome": outcome,
            "errorCode": code,
            "sourceRevision": "h0",
        })
    };
    for (outcome, code) in [
        ("producer_failed", "storage_busy: injected"),
        ("producer_failed", index_held),
        ("import_failed", "storage_busy: queue busy"),
    ] {
        assert_eq!(
            run_ended(&reply(outcome, Some(code)), "h1"),
            LaunchOutcome::Contended {
                run_id: Some("r1".into())
            },
            "{outcome} {code}"
        );
    }
    let ended = |outcome| LaunchOutcome::Finished {
        run_id: Some("r1".into()),
        outcome,
    };
    assert_eq!(
        run_ended(
            &reply("producer_failed", Some("producer_failed: exit 1")),
            "h1"
        ),
        ended(failed("producer_failed", "h0"))
    );
    assert_eq!(
        run_ended(&reply("imported", None), "h1"),
        ended(AutoOutcome::Imported)
    );
    assert_eq!(
        run_ended(&reply("cancelled", Some("cancelled: superseded")), "h1"),
        ended(AutoOutcome::Superseded)
    );
    assert_eq!(
        run_ended(&reply("abandoned", Some("abandoned")), "h1"),
        LaunchOutcome::NotReady
    );
}

#[test]
fn contention_counts_as_a_start_only_once_the_run_record_exists() {
    let base = Instant::now();
    // Refused before the record: no start, no failure, held until a newer signal.
    let mut s = ready(&[ALPHA], base);
    let token = activate_at(&mut s, ALPHA, NOW_MS + 20_000, 4);
    let contended = LaunchOutcome::Contended { run_id: None };
    assert!(s.apply(tagged(ALPHA, &token, contended), 5, base + secs(20)));
    assert_eq!(s.last_start.get(ALPHA), None);
    assert!(s.last_failure.is_empty());
    let held = at(&mut s, &Live { seen: 5, ..live() }, base, 21);
    assert_eq!(held.action, Action::None);
    assert_eq!(held.statuses[ALPHA].state, AutoState::Scheduled);
    let newer = Live { seen: 6, ..live() };
    assert_eq!(
        at(&mut s, &newer, base, 21).action,
        Action::Start(ALPHA.into())
    );

    // The run wrote its record and then met contention: its start holds the minimum interval.
    let mut s = ready(&[ALPHA], base);
    let token = activate_at(&mut s, ALPHA, NOW_MS + 20_000, 4);
    token.mark_started();
    let contended = LaunchOutcome::Contended {
        run_id: Some("r1".into()),
    };
    assert!(s.apply(tagged(ALPHA, &token, contended), 5, base + secs(20)));
    assert_eq!(s.last_start[ALPHA], NOW_MS + 20_000);
    assert_eq!(s.last_run_id[ALPHA], "r1");
    assert!(s.last_failure.is_empty());
    let waiting = at(&mut s, &newer, base, 21);
    assert_eq!(waiting.action, Action::None);
    assert_eq!(waiting.statuses[ALPHA].state, AutoState::Scheduled);
    assert_eq!(
        waiting.statuses[ALPHA].next_earliest_start,
        Some(NOW_MS + 80_000)
    );
    assert_eq!(
        at(&mut s, &newer, base, 80).action,
        Action::Start(ALPHA.into())
    );
}

fn record(
    run_id: &str,
    producer: &str,
    origin: RunOrigin,
    created_at: u64,
    state: RunState,
    outcome: Option<&str>,
    error_code: Option<&str>,
) -> RunRecord {
    RunRecord {
        version: 1,
        run_id: run_id.to_owned(),
        producer: producer.to_owned(),
        trust_profile: TrustProfile::Trusted,
        plan_sha256: "0".repeat(64),
        source_revision: format!("rev-{run_id}"),
        state,
        outcome: outcome.map(str::to_owned),
        error_code: error_code.map(str::to_owned),
        daemon: DaemonIdentity {
            pid: 1,
            start_time: 0,
        },
        process: None,
        request_id: None,
        created_at,
        finished_at: None,
        diagnostics: None,
        group_status: None,
        failure: None,
        origin,
        settings_sha256: None,
        resident: None,
        coverage: None,
        package_projects: None,
        build_output_omitted: None,
        build_scripts_without_output: None,
        build_scripts_scan: None,
        nested_roots: None,
    }
}

#[test]
fn seed_restores_last_start_failure_and_run_id() {
    let runs = [
        // Newest first. A manual run is never a seed.
        record(
            "m",
            ALPHA,
            RunOrigin::Manual,
            900,
            RunState::Done,
            Some("imported"),
            None,
        ),
        record(
            "a2",
            ALPHA,
            RunOrigin::Auto,
            800,
            RunState::Failed,
            Some("producer_failed"),
            Some("producer_failed: exit 1"),
        ),
        record(
            "a1",
            ALPHA,
            RunOrigin::Auto,
            700,
            RunState::Done,
            Some("imported"),
            None,
        ),
        record(
            "b1",
            BETA,
            RunOrigin::Auto,
            600,
            RunState::Done,
            Some("imported"),
            None,
        ),
    ];
    let seeds = seed_from(&runs);
    assert_eq!(
        seeds[ALPHA],
        Seed {
            run_id: "a2".into(),
            created_at: 800,
            failure: Some(Failure {
                code: "producer_failed".into(),
                basis: "rev-a2".into()
            }),
            fell_back: None,
        }
    );
    assert_eq!(seeds[BETA].failure, None);
    assert_eq!(seeds[BETA].run_id, "b1");

    let state = OwnerState::seeded(seeds, NOW_MS, Intervals::default());
    assert_eq!(state.last_start[ALPHA], 800);
    assert_eq!(state.last_run_id[ALPHA], "a2");
    assert_eq!(state.last_failure[ALPHA].basis, "rev-a2");
    assert!(!state.last_failure.contains_key(BETA));
}

#[test]
fn seed_treats_abandoned_and_superseded_as_not_failures() {
    for (state, outcome, code) in [
        (RunState::Failed, Some("abandoned"), Some("abandoned")),
        (
            RunState::Cancelled,
            Some("cancelled"),
            Some("cancelled: superseded"),
        ),
        (
            RunState::Cancelled,
            Some("cancelled"),
            Some("cancelled: preempted"),
        ),
        (
            RunState::Failed,
            Some("root_changed"),
            Some("root_changed: captured root lost"),
        ),
        (RunState::Done, Some("imported"), None),
        // Still running when the daemon died: not terminal, so not a failure.
        (RunState::Running, None, None),
    ] {
        let runs = [record(
            "a",
            ALPHA,
            RunOrigin::Auto,
            800,
            state,
            outcome,
            code,
        )];
        let seed = &seed_from(&runs)[ALPHA];
        assert_eq!(seed.failure, None, "{state:?} {outcome:?} {code:?}");
        // Every one of them still counts as the last start.
        assert_eq!(seed.created_at, 800);
    }
    // A user's cancel is a failure.
    let runs = [record(
        "a",
        ALPHA,
        RunOrigin::Auto,
        800,
        RunState::Cancelled,
        Some("cancelled"),
        Some("cancelled"),
    )];
    assert_eq!(
        seed_from(&runs)[ALPHA].failure.as_ref().unwrap().code,
        "cancelled"
    );
}

/// #2092: a restart knows the failure the running owner knew. A run that neither failed nor
/// imported keeps an earlier failure, and stays the last start; an import clears it.
#[test]
fn a_restart_keeps_the_failure_that_no_later_import_cleared() {
    let changed = Some(HEAD_CHANGED);
    let auto = |id: &str, at, state, outcome, code| {
        record(id, ALPHA, RunOrigin::Auto, at, state, outcome, code)
    };
    let head_changed = |id: &str, at| auto(id, at, RunState::Failed, Some("stale_basis"), changed);
    let failed = |id: &str, at| {
        auto(
            id,
            at,
            RunState::Failed,
            Some("producer_failed"),
            Some("producer_failed: exit 1"),
        )
    };
    let imported = |id: &str, at| auto(id, at, RunState::Done, Some("imported"), None);
    let superseded = |id: &str, at| {
        auto(
            id,
            at,
            RunState::Cancelled,
            Some("cancelled"),
            Some("cancelled: superseded"),
        )
    };
    let start = NOW_MS - 1000;
    // Newest first, and the run whose failure still counts.
    for (runs, kept) in [
        (vec![head_changed("b", start), failed("a", 700)], Some("a")),
        (
            vec![
                head_changed("d", start),
                head_changed("c", 900),
                superseded("b", 800),
                failed("a", 700),
            ],
            Some("a"),
        ),
        // The newest failure replaced an older one.
        (
            vec![head_changed("c", start), failed("b", 800), failed("a", 700)],
            Some("b"),
        ),
        // An import in between cleared it.
        (
            vec![
                head_changed("c", start),
                imported("b", 800),
                failed("a", 700),
            ],
            None,
        ),
        // The failure's record is no longer retained.
        (vec![head_changed("c", start), head_changed("b", 800)], None),
    ] {
        let base = Instant::now();
        let ids: Vec<String> = runs.iter().map(|run| run.run_id.clone()).collect();
        let mut s = OwnerState::seeded(seed_from(&runs), NOW_MS, Intervals::default());
        s.first = false;
        s.config = config(&[ALPHA], 10, 60);
        s.approvals.insert(ALPHA.into(), valid(ALPHA));
        assert_eq!(s.last_run_id[ALPHA], ids[0]);
        assert_eq!(s.last_start[ALPHA], start);

        // Back at the revision of the oldest run, with every time long over.
        let revision = format!("rev-{}", kept.unwrap_or("a"));
        s.set_head(head(&revision, 1, &[ALPHA]), base);
        let back = at(&mut s, &live(), base, 3600);
        // Elsewhere the failure never holds a run back.
        s.set_head(head("rev-new", 2, &[ALPHA]), base + secs(3600));
        let elsewhere = at(&mut s, &live(), base, 7200);
        if kept.is_some() {
            assert_eq!(back.statuses[ALPHA].state, AutoState::Failed, "{ids:?}");
            assert_eq!(back.action, Action::None, "{ids:?}");
        } else {
            assert_eq!(back.action, Action::Start(ALPHA.into()), "{ids:?}");
        }
        assert_ne!(
            elsewhere.statuses[ALPHA].state,
            AutoState::Failed,
            "{ids:?}"
        );
        assert_ne!(elsewhere.action, Action::None, "{ids:?}");
    }
}

#[test]
fn seed_treats_contention_as_a_start_not_a_failure() {
    for code in [
        "storage_busy: SQLite lock contention",
        "rebuild_in_progress: a publication of 9 documents has locked the index",
    ] {
        let runs = [record(
            "a",
            ALPHA,
            RunOrigin::Auto,
            800,
            RunState::Failed,
            Some("producer_failed"),
            Some(code),
        )];
        let seed = &seed_from(&runs)[ALPHA];
        assert_eq!(seed.failure, None, "{code}");
        assert_eq!(seed.created_at, 800);
    }
}

#[test]
fn user_cancel_backs_off_like_failure() {
    let base = Instant::now();
    let runs = [record(
        "a",
        ALPHA,
        RunOrigin::Auto,
        NOW_MS - 1000,
        RunState::Cancelled,
        Some("cancelled"),
        Some("cancelled"),
    )];
    let mut s = OwnerState::seeded(seed_from(&runs), NOW_MS, Intervals::default());
    s.first = false;
    s.config = config(&[ALPHA], 10, 60);
    s.approvals.insert(ALPHA.into(), valid(ALPHA));
    s.set_head(head("rev-a", 1, &[ALPHA]), base);
    let status = at(&mut s, &live(), base, 3600).statuses[ALPHA].clone();
    assert_eq!(status.state, AutoState::Failed);
    assert_eq!(
        status.reason.as_deref(),
        Some("automatic re-run failed: cancelled")
    );
    assert_eq!(status.last_run_id.as_deref(), Some("a"));
}

#[test]
fn a_seeded_start_in_the_future_is_clamped_to_now() {
    let mut seeds = BTreeMap::new();
    seeds.insert(
        ALPHA.to_owned(),
        Seed {
            run_id: "a".into(),
            created_at: NOW_MS + 1_000_000,
            failure: None,
            fell_back: None,
        },
    );
    let state = OwnerState::seeded(seeds, NOW_MS, Intervals::default());
    assert_eq!(state.last_start[ALPHA], NOW_MS);
}

#[test]
fn intervals_override_parses_every_key_or_none() {
    let parsed = Intervals::from_json(
        r#"{"quietMs":200,"minIntervalMs":0,"gateBackstopMs":300,"backstopMs":400}"#,
    )
    .unwrap();
    assert_eq!(parsed.quiet, Some(Duration::from_millis(200)));
    assert_eq!(parsed.min_interval, Some(Duration::ZERO));
    assert_eq!(parsed.gate_backstop, Duration::from_millis(300));
    assert_eq!(parsed.backstop, Duration::from_millis(400));
    assert_eq!(Intervals::from_json(r#"{"quietMs":200}"#), None);
    assert_eq!(Intervals::from_json("not json"), None);
}

// --- the loop, with fakes ---

struct FakeClock {
    base: Instant,
    offset_ms: Mutex<u64>,
}

impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            base: Instant::now(),
            offset_ms: Mutex::new(0),
        })
    }

    fn advance(&self, by: Duration) {
        *self.offset_ms.lock().unwrap() += by.as_millis() as u64;
    }

    fn elapsed(&self) -> Duration {
        Duration::from_millis(*self.offset_ms.lock().unwrap())
    }
}

impl Clock for FakeClock {
    fn instant(&self) -> Instant {
        self.base + self.elapsed()
    }

    fn epoch_ms(&self) -> u64 {
        NOW_MS + self.elapsed().as_millis() as u64
    }
}

#[derive(Default)]
struct Rt {
    version: u64,
    /// Timeouts that fired without a signal.
    expired: u64,
    /// `(seen, expired)` while the owner is blocked in `wait_state_change`.
    waiting: Option<(u64, u64)>,
    waits: Vec<(u64, Duration)>,
    /// `wake` calls. A run thread wakes only after `cell.put`, so each counts a stored outcome.
    wakes: u64,
    ready: bool,
    intent: bool,
    slot: Option<RunOrigin>,
    supersede_result: Option<AutoCancel>,
    supersedes: usize,
    launches: Vec<(String, String)>,
    outcomes: VecDeque<LaunchOutcome>,
    /// The `resident` note the next run to end recorded.
    note: Option<&'static str>,
    bump_on_launch: bool,
    /// Bump the version once the launch has its outcome, and return only once the owner has
    /// handled that signal: a publication that lands between the refusal and the owner
    /// consuming it, which the owner takes only after the run's own wake.
    bump_before_return: bool,
    /// Hold the run thread in `wake`, after it stored its outcome and before it signals: a
    /// preemption between the two.
    pause_wake: bool,
    /// The run thread is held in `wake`.
    wake_paused: bool,
    abandon: bool,
}

struct FakeRuntime {
    state: Mutex<Rt>,
    changed: Condvar,
}

impl FakeRuntime {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(Rt {
                ready: true,
                supersede_result: Some(AutoCancel::Requested),
                ..Rt::default()
            }),
            changed: Condvar::new(),
        })
    }

    fn with(&self, change: impl FnOnce(&mut Rt)) {
        change(&mut self.state.lock().unwrap());
        self.changed.notify_all();
    }

    fn bump(&self) {
        self.with(|state| state.version += 1);
    }

    /// A timeout fired: the owner wakes without a state change.
    fn expire(&self) {
        self.with(|state| state.expired += 1);
    }

    fn wait_for(&self, what: &str, ready: impl Fn(&Rt) -> bool) {
        let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
        let mut state = self.state.lock().unwrap();
        while !ready(&state) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // Unlock first: a panic holding the guard poisons the mutex, and the harness
                // teardown then aborts the process instead of reporting this hang (#1228).
                let launches = state.launches.len();
                drop(state);
                panic!("{what} did not happen (hang); launches: {launches}");
            }
            state = self.changed.wait_timeout(state, left).unwrap().0;
        }
    }

    /// The owner has handled everything signalled so far and is blocked waiting for more.
    fn quiesce(&self) {
        self.wait_for("the owner to settle", |state| {
            state.waiting == Some((state.version, state.expired))
        });
    }

    /// The `n`th launch outcome is stored, and the owner has taken it. Queue removal is not
    /// enough: the run thread stores the outcome and wakes the owner only after `launch`
    /// returns. Once that wake is counted, an owner settled at the current version read it
    /// before taking the cell.
    fn outcome_applied(&self, n: u64) {
        self.wait_for("the outcome to be stored", |state| state.wakes >= n);
        self.quiesce();
    }

    fn launches(&self) -> Vec<(String, String)> {
        self.state.lock().unwrap().launches.clone()
    }

    fn finish(&self, outcome: LaunchOutcome) {
        self.with(|state| state.outcomes.push_back(outcome));
    }
}

impl AutoRunRuntime for FakeRuntime {
    fn alive(&self) -> bool {
        true
    }

    fn phase_ready(&self) -> bool {
        self.state.lock().unwrap().ready
    }

    fn intent_pending(&self) -> bool {
        self.state.lock().unwrap().intent
    }

    fn active_origin(&self) -> Option<RunOrigin> {
        self.state.lock().unwrap().slot
    }

    fn supersede(&self, _token: &SupersedeToken) -> AutoCancel {
        let mut state = self.state.lock().unwrap();
        state.supersedes += 1;
        let result = state.supersede_result.unwrap();
        self.changed.notify_all();
        result
    }

    fn state_version(&self) -> u64 {
        self.state.lock().unwrap().version
    }

    fn wait_state_change(&self, seen: u64, timeout: Duration) {
        let mut state = self.state.lock().unwrap();
        state.waits.push((seen, timeout));
        let expired = state.expired;
        state.waiting = Some((seen, expired));
        self.changed.notify_all();
        while state.version == seen && state.expired == expired {
            state = self.changed.wait(state).unwrap();
        }
        state.waiting = None;
    }

    fn wake(&self) {
        let mut state = self.state.lock().unwrap();
        if state.pause_wake {
            state.wake_paused = true;
            self.changed.notify_all();
            while state.pause_wake && !state.abandon {
                state = self.changed.wait(state).unwrap();
            }
            state.wake_paused = false;
        }
        state.version += 1;
        state.wakes += 1;
        self.changed.notify_all();
    }

    fn launch(&self, request: LaunchRequest) -> LaunchOutcome {
        let mut state = self.state.lock().unwrap();
        state
            .launches
            .push((request.approval.producer, request.expected_revision));
        if state.bump_on_launch {
            state.version += 1;
        }
        self.changed.notify_all();
        loop {
            if let Some(outcome) = state.outcomes.pop_front() {
                if let Some(note) = state.note.take() {
                    request.token.note_resident(note);
                }
                if std::mem::take(&mut state.bump_before_return) {
                    state.version += 1;
                    self.changed.notify_all();
                    while state.waiting != Some((state.version, state.expired)) && !state.abandon {
                        state = self.changed.wait(state).unwrap();
                    }
                }
                return outcome;
            }
            if state.abandon {
                return LaunchOutcome::NotReady;
            }
            state = self.changed.wait(state).unwrap();
        }
    }
}

struct Src {
    pin_revision: u64,
    native: String,
    due: Vec<String>,
    full_runs: BTreeMap<String, String>,
    /// The usable resident driver.
    driver: bool,
    /// `pin` fails.
    pin_error: bool,
    /// `repeats_manual_run` fails.
    follow_up_error: bool,
    /// The manual run's record can't be read.
    record_unreadable: bool,
    /// The clock a failing `pin` or `head` moves by the time it was busy.
    busy: Option<(Arc<FakeClock>, Duration)>,
    follow_up_calls: usize,
    driver_calls: usize,
    configs: VecDeque<ConfigState>,
    approvals: BTreeMap<String, ApprovalRead>,
    seed: BTreeMap<String, Seed>,
    head_error: bool,
    pin_calls: usize,
    head_calls: usize,
    config_calls: usize,
}

impl Src {
    fn wait_if_busy(&self, fails: bool) {
        if let Some((clock, time)) = self.busy.as_ref().filter(|_| fails) {
            clock.advance(*time);
        }
    }
}

struct FakeSources(Mutex<Src>);

impl FakeSources {
    fn new(names: &[&str], enabled: ConfigState) -> Arc<Self> {
        Arc::new(Self(Mutex::new(Src {
            pin_revision: 1,
            native: "h1".into(),
            due: names.iter().map(|name| (*name).to_owned()).collect(),
            full_runs: BTreeMap::new(),
            driver: true,
            pin_error: false,
            follow_up_error: false,
            record_unreadable: false,
            busy: None,
            follow_up_calls: 0,
            driver_calls: 0,
            configs: VecDeque::from([enabled]),
            approvals: names
                .iter()
                .map(|name| ((*name).to_owned(), valid(name)))
                .collect(),
            seed: BTreeMap::new(),
            head_error: false,
            pin_calls: 0,
            head_calls: 0,
            config_calls: 0,
        })))
    }

    fn edit(&self, change: impl FnOnce(&mut Src)) {
        change(&mut self.0.lock().unwrap());
    }

    fn counts(&self) -> (usize, usize, usize) {
        let src = self.0.lock().unwrap();
        (src.pin_calls, src.head_calls, src.config_calls)
    }
}

impl AutoRunSources for FakeSources {
    fn pin(&self) -> Result<IndexPin> {
        let mut src = self.0.lock().unwrap();
        src.pin_calls += 1;
        src.wait_if_busy(src.pin_error);
        anyhow::ensure!(!src.pin_error, "storage_busy: injected");
        Ok(pin(src.pin_revision))
    }

    fn head(&self, producers: &[&str]) -> Result<AutoRunHead> {
        let mut src = self.0.lock().unwrap();
        src.head_calls += 1;
        src.wait_if_busy(src.head_error);
        anyhow::ensure!(!src.head_error, "storage_busy: injected");
        Ok(AutoRunHead {
            pin: pin(src.pin_revision),
            native_revision_id: src.native.clone(),
            due: producers
                .iter()
                .map(|name| ((*name).to_owned(), src.due.iter().any(|due| due == name)))
                .collect(),
            deltas: BTreeMap::new(),
            full_runs: src.full_runs.clone(),
        })
    }

    fn config(&self) -> ConfigState {
        let mut src = self.0.lock().unwrap();
        src.config_calls += 1;
        if src.configs.len() > 1 {
            src.configs.pop_front().unwrap()
        } else {
            src.configs.front().cloned().unwrap()
        }
    }

    fn approval(&self, producer: &str) -> ApprovalRead {
        self.0
            .lock()
            .unwrap()
            .approvals
            .get(producer)
            .cloned()
            .unwrap_or(ApprovalRead::Absent)
    }

    fn seed(&self) -> BTreeMap<String, Seed> {
        self.0.lock().unwrap().seed.clone()
    }

    /// Run `manual` was a manual one, under the approved trust profile and settings.
    fn repeats_manual_run(
        &self,
        _producer: &str,
        run_id: &str,
        trust: TrustProfile,
        _pin: IndexPin,
    ) -> Result<Option<bool>> {
        let mut src = self.0.lock().unwrap();
        src.follow_up_calls += 1;
        anyhow::ensure!(!src.follow_up_error, "storage_busy: injected");
        Ok(
            (!src.record_unreadable)
                .then_some(run_id == "manual" && trust == TrustProfile::Trusted),
        )
    }

    fn resident_driver(&self, _producer: &str) -> bool {
        let mut src = self.0.lock().unwrap();
        src.driver_calls += 1;
        src.driver
    }
}

struct Harness {
    rt: Arc<FakeRuntime>,
    clock: Arc<FakeClock>,
    published: Arc<Mutex<Published>>,
    closed: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn immediate() -> Intervals {
    Intervals {
        quiet: Some(Duration::ZERO),
        min_interval: Some(Duration::ZERO),
        gate_backstop: BACKSTOP,
        backstop: BACKSTOP,
    }
}

impl Harness {
    fn start(rt: &Arc<FakeRuntime>, src: &Arc<FakeSources>, intervals: Intervals) -> Self {
        Self::start_with(rt, src, intervals, thread_spawner())
    }

    fn start_with(
        rt: &Arc<FakeRuntime>,
        src: &Arc<FakeSources>,
        intervals: Intervals,
        spawn: Spawner,
    ) -> Self {
        let clock = FakeClock::new();
        let published = Arc::new(Mutex::new(Published::default()));
        let closed = Arc::new(AtomicBool::new(false));
        let deps = Deps {
            runtime: rt.clone(),
            sources: src.clone(),
            clock: clock.clone(),
            probes: Arc::new(NoProbes),
            intervals,
            spawn,
            closed: closed.clone(),
            published: published.clone(),
            status_listener: Default::default(),
        };
        let thread = std::thread::spawn(move || run_loop(deps));
        Self {
            rt: rt.clone(),
            clock,
            published,
            closed,
            thread: Some(thread),
        }
    }

    fn status(&self, producer: &str) -> AutoRunStatus {
        let published = self.published.lock().unwrap();
        published
            .statuses
            .get(producer)
            .unwrap_or(&published.fallback)
            .clone()
    }

    /// Signal the runtime and wait for the owner to finish handling it.
    fn signal(&self) {
        self.rt.bump();
        self.rt.quiesce();
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        self.rt.with(|state| {
            state.abandon = true;
            state.version += 1;
        });
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[test]
fn loop_off_reads_no_index() {
    for off in [
        ConfigState::Missing,
        config(&[ALPHA], 10, 60),
        ConfigState::Valid(BTreeMap::new()),
    ] {
        let off = match off {
            ConfigState::Valid(mut tables) => {
                for table in tables.values_mut() {
                    table.enabled = false;
                }
                ConfigState::Valid(tables)
            }
            other => other,
        };
        let rt = FakeRuntime::new();
        let src = FakeSources::new(&[ALPHA], off);
        let harness = Harness::start(&rt, &src, immediate());
        rt.quiesce();
        for _ in 0..3 {
            harness.signal();
        }
        let (pins, heads, configs) = src.counts();
        assert_eq!((pins, heads), (0, 0));
        assert!(configs >= 1);
        assert!(rt.launches().is_empty());
        assert_eq!(harness.status(ALPHA).state, AutoState::Off);
    }
}

#[test]
fn loop_config_enable_queries_head_in_same_pass() {
    let rt = FakeRuntime::new();
    let mut disabled = config(&[ALPHA], 3600, 3600);
    if let ConfigState::Valid(tables) = &mut disabled {
        tables.get_mut(ALPHA).unwrap().enabled = false;
    }
    let src = FakeSources::new(&[ALPHA], disabled);
    let harness = Harness::start(&rt, &src, Intervals::default());
    rt.quiesce();
    assert_eq!(src.counts().1, 0);

    src.edit(|src| src.configs = VecDeque::from([config(&[ALPHA], 3600, 3600)]));
    harness.clock.advance(BACKSTOP);
    rt.expire();
    rt.quiesce();
    assert_eq!(src.counts().1, 1);
    assert_eq!(harness.status(ALPHA).state, AutoState::Scheduled);

    // The pin was recorded by that pass: an unchanged pin asks nothing more.
    harness.signal();
    assert_eq!(src.counts().1, 1);
}

#[test]
fn loop_wait_timeouts_are_always_positive() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 3600, 3600));
    let harness = Harness::start(&rt, &src, Intervals::default());
    rt.quiesce();
    harness.signal();
    harness.clock.advance(secs(30));
    harness.signal();
    harness.clock.advance(BACKSTOP);
    rt.expire();
    rt.quiesce();
    let waits = rt.state.lock().unwrap().waits.clone();
    assert!(waits.len() >= 4);
    assert!(
        waits.iter().all(|(_, timeout)| !timeout.is_zero()),
        "{waits:?}"
    );
}

#[test]
fn loop_starts_on_drain_signal_before_backstop() {
    let rt = FakeRuntime::new();
    rt.with(|state| state.intent = true);
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
    let harness = Harness::start(&rt, &src, immediate());
    rt.quiesce();
    harness.signal();
    assert!(rt.launches().is_empty());
    assert_eq!(harness.status(ALPHA).state, AutoState::Scheduled);

    rt.with(|state| state.intent = false);
    rt.bump();
    rt.wait_for("the launch", |state| !state.launches.is_empty());
    assert_eq!(rt.launches(), [(ALPHA.to_owned(), "h1".to_owned())]);
    assert_eq!(rt.state.lock().unwrap().expired, 0);
    assert_eq!(harness.clock.elapsed(), Duration::ZERO);
}

#[test]
fn loop_slot_busy_waits_for_next_signal() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
    let harness = Harness::start(&rt, &src, immediate());
    rt.finish(LaunchOutcome::SlotBusy);
    rt.wait_for("the launch", |state| !state.launches.is_empty());
    rt.outcome_applied(1);
    assert_eq!(rt.launches().len(), 1);
    // The next attempt waits for a newer signal or the backstop, nothing sooner.
    let last = *rt.state.lock().unwrap().waits.last().unwrap();
    assert_eq!(last.1, BACKSTOP);
    assert_eq!(harness.status(ALPHA).state, AutoState::Scheduled);

    rt.finish(LaunchOutcome::SlotBusy);
    harness.signal();
    rt.wait_for("the retry", |state| state.launches.len() == 2);
}

#[test]
fn loop_bump_before_outcome_store_starts_nothing() {
    let rt = FakeRuntime::new();
    rt.with(|state| state.bump_on_launch = true);
    let src = FakeSources::new(&[ALPHA, BETA], config(&[ALPHA], 10, 60));
    let harness = Harness::start(&rt, &src, immediate());
    rt.wait_for("the first launch", |state| state.launches.len() == 1);
    rt.quiesce();
    assert_eq!(harness.status(ALPHA).state, AutoState::Running);

    // Q becomes due while P is still launching; the signal arrives before P's outcome.
    harness.clock.advance(secs(10));
    src.edit(|src| src.configs = VecDeque::from([config(&[ALPHA, BETA], 10, 60)]));
    harness.signal();
    harness.signal();
    assert_eq!(rt.launches().len(), 1);

    // P's launch ends: it stores its outcome, then wakes the owner. Only then does Q start.
    src.edit(|src| src.due = vec![BETA.to_owned()]);
    rt.finish(finished(AutoOutcome::Imported));
    rt.wait_for("the second launch", |state| state.launches.len() == 2);
    assert_eq!(rt.launches()[1].0, BETA);
    let state = rt.state.lock().unwrap();
    // The fake clock never reached the backstop, and no timeout fired: the signal did it.
    assert_eq!(harness.clock.elapsed(), secs(10));
    assert_eq!(state.expired, 0);
    assert!(state.waits.iter().all(|(_, timeout)| *timeout <= BACKSTOP));
    assert!(
        state
            .waits
            .iter()
            .rev()
            .find(|(_, timeout)| *timeout != BACKSTOP)
            .is_some_and(|(_, timeout)| *timeout < BACKSTOP)
    );
}

#[test]
fn newer_native_head_supersedes_once() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
    let harness = Harness::start(&rt, &src, immediate());
    rt.wait_for("the launch", |state| !state.launches.is_empty());
    rt.quiesce();
    assert_eq!(rt.state.lock().unwrap().supersedes, 0);

    src.edit(|src| {
        src.native = "h2".into();
        src.pin_revision = 2;
    });
    harness.signal();
    assert_eq!(rt.state.lock().unwrap().supersedes, 1);
    harness.signal();
    assert_eq!(rt.state.lock().unwrap().supersedes, 1);

    // The run ends cancelled as superseded: no failure, and the new head runs next.
    rt.finish(finished(AutoOutcome::Superseded));
    rt.wait_for("the rerun", |state| state.launches.len() == 2);
    assert_eq!(rt.launches()[1].1, "h2");
}

#[test]
fn a_supersede_before_install_is_retried_at_the_next_wake() {
    let rt = FakeRuntime::new();
    rt.with(|state| state.supersede_result = Some(AutoCancel::NoAutoRun));
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
    let harness = Harness::start(&rt, &src, immediate());
    rt.wait_for("the launch", |state| !state.launches.is_empty());
    rt.quiesce();
    src.edit(|src| {
        src.native = "h2".into();
        src.pin_revision = 2;
    });
    harness.signal();
    assert_eq!(rt.state.lock().unwrap().supersedes, 1);
    harness.signal();
    assert_eq!(rt.state.lock().unwrap().supersedes, 2);
    rt.with(|state| state.supersede_result = Some(AutoCancel::NotCancellable));
    harness.signal();
    harness.signal();
    assert_eq!(rt.state.lock().unwrap().supersedes, 3);
}

#[test]
fn prelaunch_failure_backs_off_within_runtime() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
    let harness = Harness::start(&rt, &src, immediate());
    rt.wait_for("the launch", |state| !state.launches.is_empty());
    rt.finish(finished(failed("plan_unavailable", "h1")));
    rt.outcome_applied(1);
    harness.signal();
    harness.signal();
    assert_eq!(rt.launches().len(), 1);
    let status = harness.status(ALPHA);
    assert_eq!(status.state, AutoState::Failed);
    assert_eq!(
        status.reason.as_deref(),
        Some("automatic re-run failed: plan_unavailable")
    );
}

#[test]
fn a_thread_that_cannot_start_reruns_the_pass_at_once() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA, BETA], config(&[ALPHA, BETA], 10, 60));
    let refused = Arc::new(AtomicBool::new(false));
    let spawn: Spawner = {
        let (refused, real) = (refused.clone(), thread_spawner());
        Arc::new(move |job| {
            if refused.swap(true, Ordering::SeqCst) {
                real(job)
            } else {
                Err(std::io::Error::other("no threads"))
            }
        })
    };
    let harness = Harness::start_with(&rt, &src, immediate(), spawn);
    // No bump, no timeout: the failed spawn alone leads to the next candidate.
    rt.wait_for("the second candidate", |state| !state.launches.is_empty());
    assert_eq!(rt.launches(), [(BETA.to_owned(), "h1".to_owned())]);
    rt.quiesce();
    assert_eq!(rt.state.lock().unwrap().expired, 0);
    let status = harness.status(ALPHA);
    assert_eq!(status.state, AutoState::Failed);
    assert_eq!(
        status.reason.as_deref(),
        Some("automatic re-run failed: internal_error")
    );
    // The in-memory failure holds at this head.
    harness.signal();
    assert_eq!(rt.launches().len(), 1);
}

#[test]
fn the_prespawn_recheck_replaces_the_first_decision() {
    let rt = FakeRuntime::new();
    // First read: both enabled, so alpha is chosen. The recheck reads alpha disabled and beta
    // enabled: alpha is not started, and the re-run pass starts beta.
    let mut recheck = config(&[ALPHA, BETA], 10, 60);
    if let ConfigState::Valid(tables) = &mut recheck {
        tables.get_mut(ALPHA).unwrap().enabled = false;
    }
    let src = FakeSources::new(&[ALPHA, BETA], config(&[ALPHA, BETA], 10, 60));
    src.edit(|src| src.configs.push_back(recheck));
    let harness = Harness::start(&rt, &src, immediate());
    rt.wait_for("a launch", |state| !state.launches.is_empty());
    rt.quiesce();
    assert_eq!(rt.launches(), [(BETA.to_owned(), "h1".to_owned())]);
    assert_eq!(rt.state.lock().unwrap().expired, 0);
    // The recheck's statuses were published.
    assert_eq!(harness.status(ALPHA).state, AutoState::Off);
    assert_eq!(harness.status(BETA).state, AutoState::Running);
}

#[test]
fn store_error_keeps_previous_statuses_and_due_since() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 3600, 3600));
    let harness = Harness::start(&rt, &src, Intervals::default());
    rt.quiesce();
    let before = harness.status(ALPHA);
    assert_eq!(before.state, AutoState::Scheduled);
    assert!(before.due_since.is_some());

    src.edit(|src| {
        src.head_error = true;
        src.pin_revision = 2;
    });
    harness.clock.advance(secs(5));
    harness.signal();
    assert_eq!(harness.status(ALPHA), before);
    let failed_calls = src.counts().1;

    // The next wake retries the read, and the published head recovers.
    src.edit(|src| src.head_error = false);
    harness.signal();
    assert!(src.counts().1 > failed_calls);
    assert_eq!(harness.status(ALPHA).due_since, before.due_since);
}

#[test]
fn reactivation_seed_keeps_failure_and_interval() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
    src.edit(|src| {
        src.native = "rev-a".into();
        src.seed.insert(
            ALPHA.into(),
            Seed {
                run_id: "a".into(),
                created_at: NOW_MS,
                failure: Some(Failure {
                    code: "producer_failed".into(),
                    basis: "rev-a".into(),
                }),
                fell_back: None,
            },
        );
    });
    let harness = Harness::start(&rt, &src, Intervals::default());
    rt.quiesce();
    let status = harness.status(ALPHA);
    assert_eq!(status.state, AutoState::Failed);
    assert_eq!(status.last_run_id.as_deref(), Some("a"));
    assert!(rt.launches().is_empty());
}

#[test]
fn review_refusal_must_be_bound_to_the_approval_that_launched() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA], base);
    let token = activate(&mut s, ALPHA, NOW_MS);
    // A manual import replaces approval A with B while A's launch is still planning.
    let mut replacement = approval(ALPHA);
    replacement.approved_at += 1;
    replacement.template_sha256 = "b".repeat(64);
    s.approvals
        .insert(ALPHA.to_owned(), ApprovalRead::Valid(Box::new(replacement)));
    s.apply(tagged(ALPHA, &token, LaunchOutcome::NeedsApproval), 1, base);
    let decision = at(&mut s, &live(), base, 60);
    assert_ne!(
        decision.statuses[ALPHA].state,
        AutoState::NeedsApproval,
        "approval B was never tried; a refusal of A must not poison B"
    );
}

#[test]
fn review_old_template_refusal_must_not_poison_reloaded_approval() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
    let harness = Harness::start(&rt, &src, immediate());
    // A launch has copied approval A and is planning outside the decider thread.
    rt.wait_for("approval A launch", |state| state.launches.len() == 1);
    rt.quiesce();
    assert_eq!(harness.status(ALPHA).state, AutoState::Running);
    let before = src.counts();
    // A manual run imports at the same native revision and replaces A with B.
    // Its semantic-only publication wakes the decider while A remains in flight.
    let mut replacement = approval(ALPHA);
    replacement.approved_at += 1;
    replacement.template_sha256 = "b".repeat(64);
    src.edit(|src| {
        src.approvals
            .insert(ALPHA.to_owned(), ApprovalRead::Valid(Box::new(replacement)));
        src.pin_revision += 1;
    });
    harness.signal();
    assert!(
        src.counts().2 > before.2,
        "pin signal must reload config/approvals"
    );
    assert_eq!(rt.launches().len(), 1, "old launch remains active");
    assert_eq!(harness.status(ALPHA).state, AutoState::Running);
    let version = rt.state.lock().unwrap().version;
    // The old launch A now returns its template mismatch.
    rt.finish(LaunchOutcome::NeedsApproval);
    rt.wait_for("A refusal applied", |state| {
        state.version > version && state.waiting == Some((state.version, state.expired))
    });
    let status = harness.status(ALPHA);
    assert_ne!(
        status.state,
        AutoState::NeedsApproval,
        "B was loaded while A was in flight, but only A's template was refused"
    );
}

#[test]
fn loop_contended_launch_reruns_after_the_publication_at_the_same_head() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
    let harness = Harness::start(&rt, &src, immediate());
    rt.finish(LaunchOutcome::Contended { run_id: None });
    rt.wait_for("the launch", |state| !state.launches.is_empty());
    rt.outcome_applied(1);
    // Held, not failed: the producer stays scheduled and nothing starts before a new signal.
    let status = harness.status(ALPHA);
    assert_eq!(status.state, AutoState::Scheduled);
    assert_eq!(
        status.reason.as_deref(),
        Some(crate::store::RERUN_SCHEDULED)
    );
    assert_eq!(rt.launches().len(), 1);
    let last = *rt.state.lock().unwrap().waits.last().unwrap();
    assert_eq!(last.1, BACKSTOP);

    // The rebuild publishes: a new pin at the same native head, and its state signal. The rerun
    // gets no outcome and stays in flight: an ended rerun would let the owner start a third
    // launch at the still-due fake head, and a test thread that looked late would never see
    // exactly two (#1228).
    src.edit(|src| src.pin_revision = 2);
    rt.bump();
    rt.wait_for("the rerun", |state| state.launches.len() == 2);
    rt.quiesce();
    assert_eq!(rt.launches().len(), 2);
    assert_eq!(rt.launches()[1], (ALPHA.to_owned(), "h1".to_owned()));
    // The signal did it: no timeout fired and the fake clock never moved.
    assert_eq!(rt.state.lock().unwrap().expired, 0);
    assert_eq!(harness.clock.elapsed(), Duration::ZERO);
}

#[test]
fn loop_real_failure_stays_failed_until_the_basis_changes() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
    let harness = Harness::start(&rt, &src, immediate());
    rt.finish(finished(failed("producer_failed", "h1")));
    rt.wait_for("the launch", |state| !state.launches.is_empty());
    rt.outcome_applied(1);
    assert_eq!(harness.status(ALPHA).state, AutoState::Failed);

    // A publication at the same native head ends nothing.
    src.edit(|src| src.pin_revision = 2);
    harness.signal();
    harness.signal();
    assert_eq!(rt.launches().len(), 1);
    let status = harness.status(ALPHA);
    assert_eq!(status.state, AutoState::Failed);
    assert_eq!(
        status.reason.as_deref(),
        Some("automatic re-run failed: producer_failed")
    );

    // A new native basis does.
    src.edit(|src| {
        src.native = "h2".into();
        src.pin_revision = 3;
    });
    harness.signal();
    rt.wait_for("the rerun", |state| state.launches.len() == 2);
    assert_eq!(rt.launches()[1], (ALPHA.to_owned(), "h2".to_owned()));
}

/// Every non-start the owner holds until the next state signal or the backstop.
fn held_outcomes() -> [LaunchOutcome; 4] {
    [
        LaunchOutcome::NotReady,
        LaunchOutcome::SlotBusy,
        LaunchOutcome::HeadMoved,
        LaunchOutcome::Contended { run_id: None },
    ]
}

#[test]
fn loop_publication_between_refusal_and_consume_reruns_at_once() {
    let mut absorbed = Vec::new();
    for outcome in held_outcomes() {
        let rt = FakeRuntime::new();
        let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
        // The refusal is decided, then a publication lands and signals. The owner handles that
        // signal before the run thread stores the outcome, and takes the outcome only after
        // the run's own wake.
        rt.with(|state| state.bump_before_return = true);
        rt.finish(outcome.clone());
        let harness = Harness::start(&rt, &src, immediate());
        rt.outcome_applied(1);
        // No further signal: the publication's own credit starts the re-run at the same head.
        if harness.status(ALPHA).state != AutoState::Running {
            absorbed.push(outcome);
            continue;
        }
        rt.wait_for("the rerun", |state| state.launches.len() == 2);
        assert_eq!(rt.launches()[1], (ALPHA.to_owned(), "h1".to_owned()));
        assert_eq!(rt.state.lock().unwrap().expired, 0);
        assert_eq!(harness.clock.elapsed(), Duration::ZERO);
    }
    assert_eq!(
        absorbed,
        [],
        "these holds absorbed the publication's credit"
    );
}

#[test]
fn loop_own_wake_after_the_consume_does_not_release_the_hold() {
    let mut released = Vec::new();
    for outcome in held_outcomes() {
        let rt = FakeRuntime::new();
        let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
        // The run thread stores its outcome and is preempted before its own wake.
        rt.with(|state| state.pause_wake = true);
        rt.finish(outcome.clone());
        let harness = Harness::start(&rt, &src, immediate());
        rt.wait_for("the outcome stored, its wake not yet", |state| {
            state.wake_paused
        });
        rt.quiesce();
        // A timeout wakes the owner first: it takes the outcome before that wake.
        rt.expire();
        rt.quiesce();
        assert_eq!(
            harness.status(ALPHA).state,
            AutoState::Scheduled,
            "{outcome:?}"
        );
        // The late own wake is no publication: it must not release the hold.
        rt.with(|state| state.pause_wake = false);
        rt.outcome_applied(1);
        if harness.status(ALPHA).state != AutoState::Scheduled {
            released.push(outcome);
            continue;
        }
        assert_eq!(rt.launches().len(), 1);
        let last = *rt.state.lock().unwrap().waits.last().unwrap();
        assert_eq!(last.1, BACKSTOP);
        // The next signal does.
        harness.signal();
        assert_eq!(
            harness.status(ALPHA).state,
            AutoState::Running,
            "{outcome:?}"
        );
        rt.wait_for("the rerun", |state| state.launches.len() == 2);
        assert_eq!(harness.clock.elapsed(), Duration::ZERO);
    }
    assert_eq!(released, [], "these holds were released by their own wake");
}

#[test]
fn loop_head_move_after_the_decision_reruns_at_the_new_head_at_once() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
    let first = Arc::new(AtomicBool::new(true));
    let spawn: Spawner = {
        let (rt, src, real) = (rt.clone(), src.clone(), thread_spawner());
        Arc::new(move |job| {
            if !first.swap(false, Ordering::SeqCst) {
                return real(job);
            }
            let (rt, src) = (rt.clone(), src.clone());
            real(Box::new(move || {
                // The head moves after the owner decided to launch, before the launch runs,
                // and the owner handles that publication while the launch is in flight.
                src.edit(|src| {
                    src.native = "h2".into();
                    src.pin_revision = 2;
                });
                rt.bump();
                rt.quiesce();
                job();
            }))
        })
    };
    rt.finish(LaunchOutcome::HeadMoved);
    let harness = Harness::start_with(&rt, &src, immediate(), spawn);
    rt.outcome_applied(1);
    // The launch decision never saw that publication: it starts the re-run at the new head.
    assert_eq!(harness.status(ALPHA).state, AutoState::Running);
    rt.wait_for("the rerun", |state| state.launches.len() == 2);
    assert_eq!(
        rt.launches(),
        [
            (ALPHA.to_owned(), "h1".to_owned()),
            (ALPHA.to_owned(), "h2".to_owned())
        ]
    );
    assert_eq!(rt.state.lock().unwrap().expired, 0);
    assert_eq!(harness.clock.elapsed(), Duration::ZERO);
}

/// The resident policy (#1420) follows the same configuration and approval reads as a re-run:
/// only an enabled, `resident` table with an approval that allows an automatic run is kept.
#[test]
fn resident_policy_follows_config_and_approval() {
    use crate::producer::resident::Retained;
    let base = Instant::now();
    let mut s = ready(&[ALPHA, BETA], base);
    if let ConfigState::Valid(tables) = &mut s.config {
        let alpha = tables.get_mut(ALPHA).unwrap();
        alpha.resident = true;
        alpha.resident_idle = secs(90);
        alpha.load_gate = false;
    }
    let policy = s.resident_policy();
    assert_eq!(policy.fallback, Retained::Off);
    assert_eq!(
        policy.producers[ALPHA],
        Retained::Allowed {
            idle: secs(90),
            battery_gate: true,
            load_gate: false,
        }
    );
    assert_eq!(policy.producers[BETA], Retained::Off);

    s.approvals.insert(ALPHA.into(), ApprovalRead::Absent);
    assert_eq!(
        s.resident_policy().producers[ALPHA],
        Retained::NeedsApproval("no approval record".into())
    );
    s.approvals.insert(ALPHA.into(), valid(ALPHA));
    let refused = approval(ALPHA);
    s.template_refused.insert(
        ALPHA.into(),
        (refused.template_sha256.clone(), refused.approved_at),
    );
    assert_eq!(
        s.resident_policy().producers[ALPHA],
        Retained::NeedsApproval("approval template changed".into())
    );

    s.config = ConfigState::Invalid("producers.toml syntax error");
    let policy = s.resident_policy();
    assert!(policy.producers.is_empty());
    assert_eq!(
        policy.fallback,
        Retained::InvalidConfig("producers.toml syntax error".into())
    );
    s.config = ConfigState::Missing;
    assert_eq!(s.resident_policy(), Default::default());
}

/// One follow-up per manual import (#1834): the automatic import, resident or fallen back to
/// the batch command, ends it; a later manual import at the same head is due once more.
#[test]
fn loop_starts_one_resident_run_per_manual_import() {
    let rt = FakeRuntime::new();
    let src = manual_sources();
    let harness = Harness::start(&rt, &src, immediate());
    for launches in 1..=2 {
        rt.wait_for("the follow-up", |state| state.launches.len() == launches);
        // Its import publishes a selection of its own before its outcome is stored.
        src.edit(|src| {
            src.pin_revision += 1;
            src.full_runs = full_run(ALPHA, "auto");
        });
        rt.finish(finished(AutoOutcome::Imported));
        rt.outcome_applied(launches as u64);
        harness.signal();
        harness.signal();
        assert_eq!(rt.launches().len(), launches);
        assert_eq!(harness.status(ALPHA).state, AutoState::Idle);
        if launches == 1 {
            src.edit(|src| {
                src.pin_revision += 1;
                src.full_runs = full_run(ALPHA, "manual");
            });
            harness.signal();
        }
    }
}

/// The wait the owner is in, once it has settled.
fn current_wait(rt: &FakeRuntime) -> Duration {
    rt.quiesce();
    rt.state.lock().unwrap().waits.last().unwrap().1
}

/// A run ended and the read that would show its import fails: the head from before the run is
/// no basis for another start, for an edit's run as for a follow-up. The read is tried again
/// with no signal, after a wait that starts once the busy read, here one of 5 s, gave up.
#[test]
fn loop_starts_nothing_on_a_head_it_could_not_read_again() {
    let edited = || FakeSources::new(&[ALPHA], config(&[ALPHA], 10, 60));
    for (src, pin_fails) in [
        (manual_sources(), true),
        (manual_sources(), false),
        (edited(), true),
        (edited(), false),
    ] {
        let rt = FakeRuntime::new();
        let harness = Harness::start(&rt, &src, immediate());
        rt.wait_for("the launch", |state| state.launches.len() == 1);
        src.edit(|src| {
            src.pin_revision += 1;
            src.due.clear();
            src.full_runs = full_run(ALPHA, "auto");
            src.pin_error = pin_fails;
            src.head_error = !pin_fails;
            src.busy = Some((harness.clock.clone(), secs(5)));
        });
        rt.finish(finished(AutoOutcome::Imported));
        rt.outcome_applied(1);
        assert_eq!(rt.launches().len(), 1);
        assert_eq!(current_wait(&rt), READ_RETRY);

        // Each further failure waits longer.
        harness.clock.advance(READ_RETRY);
        rt.expire();
        assert_eq!(current_wait(&rt), READ_RETRY * 2);

        src.edit(|src| {
            src.pin_error = false;
            src.head_error = false;
        });
        harness.clock.advance(READ_RETRY * 2);
        rt.expire();
        rt.quiesce();
        assert_eq!(harness.status(ALPHA).state, AutoState::Idle);
        assert_eq!(rt.launches().len(), 1);
        harness.signal();
        assert_eq!(rt.launches().len(), 1);
    }
}

/// ALPHA, resident, with a manual import, and BETA, which an edit makes due.
fn two_sources() -> (Arc<FakeSources>, ConfigState) {
    let ConfigState::Valid(mut tables) = config(&[ALPHA, BETA], 10, 60) else {
        unreachable!()
    };
    tables.get_mut(ALPHA).unwrap().resident = true;
    let src = FakeSources::new(&[ALPHA, BETA], ConfigState::Valid(tables.clone()));
    src.edit(|src| {
        src.due = vec![BETA.to_owned()];
        src.full_runs = full_run(ALPHA, "manual");
    });
    (src, ConfigState::Valid(tables))
}

/// Contention over one producer's follow-up starts no other producer either, and the producer
/// keeps its status and its place.
#[test]
fn loop_starts_nothing_while_one_follow_up_is_undecided() {
    let rt = FakeRuntime::new();
    rt.with(|state| state.intent = true);
    let (src, _) = two_sources();
    src.edit(|src| src.due.clear());
    let harness = Harness::start(&rt, &src, immediate());
    rt.quiesce();
    let before = harness.status(ALPHA);
    assert_eq!(before.state, AutoState::Scheduled);

    harness.clock.advance(secs(5));
    src.edit(|src| {
        src.pin_revision += 1;
        src.due = vec![BETA.to_owned()];
        src.follow_up_error = true;
    });
    rt.with(|state| state.intent = false);
    harness.signal();
    assert!(rt.launches().is_empty());
    assert_eq!(harness.status(ALPHA), before);
    assert_eq!(harness.status(BETA).state, AutoState::Scheduled);
    assert_eq!(current_wait(&rt), READ_RETRY);

    src.edit(|src| src.follow_up_error = false);
    harness.clock.advance(READ_RETRY);
    rt.expire();
    rt.wait_for("the oldest due", |state| state.launches.len() == 1);
    assert_eq!(rt.launches()[0].0, ALPHA);
}

/// The same in the recheck just before a start, which reads that ALPHA became resident.
#[test]
fn loop_starts_nothing_when_the_recheck_meets_contention() {
    let rt = FakeRuntime::new();
    let (src, resident) = two_sources();
    src.edit(|src| {
        src.configs = VecDeque::from([config(&[ALPHA, BETA], 10, 60), resident]);
        src.follow_up_error = true;
    });
    let harness = Harness::start(&rt, &src, immediate());
    assert_eq!(current_wait(&rt), READ_RETRY);
    assert!(rt.launches().is_empty());
    src.edit(|src| src.follow_up_error = false);
    harness.clock.advance(READ_RETRY);
    rt.expire();
    rt.wait_for("a launch", |state| state.launches.len() == 1);
}

/// The approval is read again with a changed pin, also when the first read of that pin failed.
#[test]
fn loop_reads_the_approval_after_a_failed_pin_read() {
    let rt = FakeRuntime::new();
    let src = manual_sources();
    src.edit(|src| src.approvals.clear());
    let harness = Harness::start(&rt, &src, immediate());
    rt.quiesce();
    src.edit(|src| {
        src.pin_error = true;
        src.pin_revision += 1;
    });
    harness.signal();
    src.edit(|src| {
        src.pin_error = false;
        src.approvals = BTreeMap::from([(ALPHA.to_owned(), valid(ALPHA))]);
    });
    harness.clock.advance(READ_RETRY);
    rt.expire();
    rt.wait_for("the follow-up", |state| state.launches.len() == 1);
}

/// A record an I/O error hides is asked for again at the next pass, and holds nothing back.
#[test]
fn loop_asks_again_for_a_record_it_could_not_read() {
    let rt = FakeRuntime::new();
    let src = manual_sources();
    src.edit(|src| src.record_unreadable = true);
    let harness = Harness::start(&rt, &src, immediate());
    assert_eq!(current_wait(&rt), BACKSTOP);
    assert_eq!(harness.status(ALPHA).state, AutoState::Idle);
    src.edit(|src| src.record_unreadable = false);
    harness.clock.advance(BACKSTOP);
    rt.expire();
    rt.wait_for("the follow-up", |state| state.launches.len() == 1);
}

#[test]
fn only_an_io_error_may_pass() {
    let io = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    assert!(is_io(&anyhow::Error::new(io).context("read run.json")));
    assert!(!is_io(&anyhow::anyhow!(
        "producer_state_corrupt: run record"
    )));
}

/// The settings are derived once per selection, however often the owner wakes; contention there
/// is tried again soon.
#[test]
fn loop_decides_a_follow_up_once_per_selection_and_retries_contention() {
    let rt = FakeRuntime::new();
    let src = manual_sources();
    src.edit(|src| {
        src.follow_up_error = true;
        src.driver = false;
    });
    let harness = Harness::start(&rt, &src, immediate());
    assert_eq!(current_wait(&rt), READ_RETRY);
    assert_eq!(harness.status(ALPHA).state, AutoState::Idle);
    src.edit(|src| src.follow_up_error = false);
    harness.clock.advance(READ_RETRY);
    rt.expire();
    rt.quiesce();
    let calls = src.0.lock().unwrap().follow_up_calls;
    harness.signal();
    harness.signal();
    assert_eq!(src.0.lock().unwrap().follow_up_calls, calls);
    assert!(rt.launches().is_empty());
}

/// Nothing is asked about a producer that a follow-up can't be due for: its resident server is
/// off, it has no valid approval, an edit makes it due, or its run failed at this head.
#[test]
fn loop_asks_only_about_a_producer_a_follow_up_could_start() {
    let off = manual_sources();
    off.edit(|src| src.configs = VecDeque::from([config(&[ALPHA], 10, 60)]));
    let unapproved = manual_sources();
    unapproved.edit(|src| src.approvals.clear());
    let edited = manual_sources();
    edited.edit(|src| src.due = vec![ALPHA.to_owned()]);
    let failed = manual_sources();
    failed.edit(|src| {
        src.seed = BTreeMap::from([(
            ALPHA.to_owned(),
            Seed {
                run_id: "run".into(),
                created_at: NOW_MS,
                failure: Some(Failure {
                    code: "timed_out".into(),
                    basis: "h1".into(),
                }),
                fell_back: None,
            },
        )]);
    });
    for (src, state) in [
        (off, AutoState::Idle),
        (unapproved, AutoState::NeedsApproval),
        (edited, AutoState::Running),
        (failed, AutoState::Failed),
    ] {
        let rt = FakeRuntime::new();
        let harness = Harness::start(&rt, &src, immediate());
        rt.quiesce();
        harness.signal();
        assert_eq!(harness.status(ALPHA).state, state);
        let src = src.0.lock().unwrap();
        assert_eq!((src.follow_up_calls, src.driver_calls), (0, 0), "{state:?}");
    }
}

/// `resident` is turned on after the driver went away: the driver is looked at when the
/// decision is made, so nothing starts until it is back. It raises no signal: the backstop
/// finds it.
#[test]
fn loop_needs_the_driver_when_it_decides() {
    let rt = FakeRuntime::new();
    let src = manual_sources();
    src.edit(|src| src.configs = VecDeque::from([config(&[ALPHA], 10, 60)]));
    let harness = Harness::start(&rt, &src, immediate());
    rt.quiesce();
    src.edit(|src| {
        src.driver = false;
        src.configs = VecDeque::from([resident_config(ALPHA, 10, 60)]);
    });
    harness.clock.advance(BACKSTOP);
    rt.expire();
    rt.quiesce();
    assert_eq!(harness.status(ALPHA).state, AutoState::Idle);
    assert!(rt.launches().is_empty());
    src.edit(|src| src.driver = true);
    harness.clock.advance(BACKSTOP);
    rt.expire();
    rt.wait_for("the follow-up", |state| state.launches.len() == 1);
}

/// The first manual run publishes its import before it writes the approval. Its end, which the
/// runtime signals, makes the owner read the approval: no wait for the backstop.
#[test]
fn loop_reads_the_approval_when_a_manual_run_ends() {
    let rt = FakeRuntime::new();
    rt.with(|state| state.slot = Some(RunOrigin::Manual));
    let src = manual_sources();
    src.edit(|src| src.approvals.clear());
    let harness = Harness::start(&rt, &src, immediate());
    src.edit(|src| src.pin_revision += 1);
    harness.signal();
    assert_eq!(harness.status(ALPHA).state, AutoState::NeedsApproval);
    src.edit(|src| {
        src.approvals = BTreeMap::from([(ALPHA.to_owned(), valid(ALPHA))]);
    });
    rt.with(|state| {
        state.slot = None;
        state.version += 1;
    });
    rt.wait_for("the follow-up", |state| state.launches.len() == 1);
    assert_eq!(harness.clock.elapsed(), Duration::ZERO);
    assert_eq!(rt.state.lock().unwrap().expired, 0);
}

// --- the times after a fallback (#2001) ---

/// The note of an automatic scip-typescript run in a project with `references`.
fn references_note() -> &'static str {
    use crate::producer::{ProducerName, profiles, resident_use, settings};
    let row = profiles::row(
        Target::Real(ProducerName::ScipTypescript),
        TrustProfile::Restricted,
    )
    .unwrap();
    let references = settings::Setting {
        name: "typescript.projectReferences",
        value: serde_json::json!(["packages/a/tsconfig.json"]),
        source: settings::Source::Project,
        from: Vec::new(),
        detail: String::new(),
    };
    resident_use::unserved(&row, &[references]).unwrap()
}

/// ALPHA's automatic run `run_id` with the `resident` note `note`, cancelled for a newer head.
fn noted(run_id: &str, note: Option<&str>) -> RunRecord {
    let mut record = record(
        run_id,
        ALPHA,
        RunOrigin::Auto,
        NOW_MS,
        RunState::Cancelled,
        Some("cancelled"),
        Some("cancelled: superseded"),
    );
    record.resident = note.map(str::to_owned);
    record
}

/// A harness whose ALPHA has a resident server and its short times (2 s and 5 s), with the
/// first run in flight, started 2 s after the harness.
fn resident_loop() -> (Arc<FakeRuntime>, Arc<FakeSources>, Harness) {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], resident_config(ALPHA, 2, 5));
    let harness = Harness::start(&rt, &src, Intervals::default());
    rt.quiesce();
    pass(&harness, 2, 1);
    (rt, src, harness)
}

/// `after` more seconds pass, and the owner has then started `launches` runs in all: none a
/// second earlier.
fn pass(harness: &Harness, after: u64, launches: usize) {
    harness.clock.advance(secs(after - 1));
    harness.rt.expire();
    harness.rt.quiesce();
    assert_eq!(harness.rt.launches().len(), launches - 1, "a second early");
    harness.clock.advance(secs(1));
    harness.rt.expire();
    harness
        .rt
        .wait_for("the run", |state| state.launches.len() == launches);
}

/// The `n`th run ends `outcome` with the `resident` note `note`, and an edit has moved the head.
fn end_run(
    harness: &Harness,
    src: &FakeSources,
    n: u64,
    outcome: AutoOutcome,
    note: Option<&'static str>,
) {
    src.edit(|src| {
        src.pin_revision += 1;
        src.native = format!("after-{n}");
    });
    harness.rt.with(|state| state.note = note);
    harness.rt.finish(finished(outcome));
    harness.rt.outcome_applied(n);
}

/// In a project with `references` every run is a full batch run, also one an edit cancels: the
/// next waits for 60 s without changes and 120 s since the last start. A run through the server
/// brings the short times back.
#[test]
fn loop_a_project_with_references_waits_as_without_the_server() {
    let (_rt, src, harness) = resident_loop();
    let batch = Some(references_note());
    end_run(&harness, &src, 1, AutoOutcome::Imported, batch);
    let status = harness.status(ALPHA);
    assert_eq!(status.state, AutoState::Scheduled);
    assert_eq!(status.next_earliest_start, Some(NOW_MS + 122_000));
    pass(&harness, 120, 2);

    // Cancelled 100 s in, the edit's 60 s of quiet end after the 120 s.
    harness.clock.advance(secs(100));
    end_run(&harness, &src, 2, AutoOutcome::Superseded, batch);
    pass(&harness, 60, 3);

    let served = Some("resident: delta");
    end_run(&harness, &src, 3, AutoOutcome::Imported, served);
    pass(&harness, 5, 4);
}

/// The server crashes once: one run waits, and the run after it, through the server, does not.
#[test]
fn loop_a_crashed_server_slows_one_run() {
    let (_rt, src, harness) = resident_loop();
    let crashed = Some("resident: failed (end of output)");
    end_run(&harness, &src, 1, AutoOutcome::Imported, crashed);
    pass(&harness, 120, 2);
    let served = Some("resident: full (first use)");
    end_run(&harness, &src, 2, AutoOutcome::Imported, served);
    pass(&harness, 5, 3);
}

/// A run that recorded no choice, such as one cancelled before it, leaves the times as they
/// were, short or long.
#[test]
fn loop_a_run_that_chose_nothing_changes_no_times() {
    let (_rt, src, harness) = resident_loop();
    end_run(&harness, &src, 1, AutoOutcome::Superseded, None);
    pass(&harness, 5, 2);
    let batch = Some(references_note());
    end_run(&harness, &src, 2, AutoOutcome::Superseded, batch);
    pass(&harness, 120, 3);
    end_run(&harness, &src, 3, AutoOutcome::Superseded, None);
    pass(&harness, 120, 4);
}

/// The end of another producer's run, whatever it recorded, leaves ALPHA's times alone.
#[test]
fn another_producers_run_changes_no_times() {
    let base = Instant::now();
    let mut s = ready(&[ALPHA, BETA], base);
    let mut end = |producer: &str, note: Option<&str>| {
        let token = activate(&mut s, producer, NOW_MS);
        if let Some(note) = note {
            token.note_resident(note);
        }
        let done = tagged(producer, &token, finished(AutoOutcome::Imported));
        assert!(s.apply(done, 1, base));
        s.fallbacks.iter().cloned().collect::<Vec<_>>()
    };
    assert_eq!(end(ALPHA, Some("resident: backoff")), [ALPHA]);
    assert_eq!(end(BETA, None), [ALPHA]);
    assert_eq!(end(BETA, Some("resident: backoff")), [ALPHA, BETA]);
    assert_eq!(end(BETA, Some("resident: delta")), [ALPHA]);
    assert_eq!(end(ALPHA, Some("resident: delta")), [""; 0]);
}

/// A restarted daemon takes both the last start and the times from the run records.
#[test]
fn loop_a_restart_keeps_the_times_after_a_fallback() {
    let rt = FakeRuntime::new();
    let src = FakeSources::new(&[ALPHA], resident_config(ALPHA, 2, 5));
    src.edit(|src| src.seed = seed_from(&[noted("r1", Some(references_note()))]));
    let harness = Harness::start(&rt, &src, Intervals::default());
    rt.quiesce();
    pass(&harness, 120, 1);
}

/// A producer state directory on disk.
struct Disk {
    state: StateDir,
    _temp: tempfile::TempDir,
}

impl Disk {
    fn new() -> Self {
        use crate::store::topology::{TopologyRoots, WorkspaceIdentity};
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let roots =
            TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
        let identity = WorkspaceIdentity::discover(Some(&work), &work).unwrap();
        Self {
            state: StateDir::open(&roots, &identity).unwrap(),
            _temp: temp,
        }
    }

    /// The fallbacks a restarted owner takes from the records.
    fn restarted(&self) -> BTreeSet<String> {
        let seeds = seed_from(&self.state.runs().unwrap());
        OwnerState::seeded(seeds, NOW_MS, Intervals::default()).fallbacks
    }
}

/// What a restart finds on disk: the newest readable note counts, also beside a newer record
/// that can't be read; without a readable one there is no choice.
#[test]
fn a_restart_takes_the_choice_only_from_a_readable_record() {
    let disk = Disk::new();
    assert_eq!(disk.restarted(), BTreeSet::new());
    let (old, new) = ("1".repeat(32), "2".repeat(32));
    let path = disk.state.create_run_dir(&old).unwrap().join("run.json");
    disk.state
        .write_run_record(&noted(&old, Some(references_note())))
        .unwrap();
    assert_eq!(disk.restarted(), BTreeSet::from([ALPHA.to_owned()]));
    let newer = disk.state.create_run_dir(&new).unwrap();
    std::fs::write(newer.join("run.json"), "{").unwrap();
    assert_eq!(disk.restarted(), BTreeSet::from([ALPHA.to_owned()]));
    std::fs::write(path, "{").unwrap();
    assert_eq!(disk.restarted(), BTreeSet::new());
}

/// The write of a run's note fails, and its last write then puts the note on disk: the live
/// owner and a restarted one decide the same, for a fallback and for a run the server served.
#[test]
fn a_note_first_written_with_the_outcome_counts_live_and_after_a_restart() {
    let base = Instant::now();
    let fallback = BTreeSet::from([ALPHA.to_owned()]);
    for (note, before, after) in [
        (references_note(), BTreeSet::new(), fallback.clone()),
        ("resident: delta", fallback, BTreeSet::new()),
    ] {
        let disk = Disk::new();
        let run_id = "1".repeat(32);
        let dir = disk.state.create_run_dir(&run_id).unwrap();
        let mut s = ready(&[ALPHA], base);
        s.fallbacks = before;
        let token = activate(&mut s, ALPHA, NOW_MS);
        let mut recorder = crate::producer::run::Recorder {
            state: &disk.state,
            record: noted(&run_id, None),
            token: Some(token.clone()),
        };
        // A directory where the write stages its file fails it before the rename.
        let stage = dir.join(format!(".run.json.tmp-{}", std::process::id()));
        std::fs::create_dir(&stage).unwrap();
        let written = recorder.update(|record| record.resident = Some(note.to_owned()));
        assert!(written.is_err(), "{note}");
        assert_eq!(token.fell_back(), None, "{note}: not on disk yet");
        std::fs::remove_dir(&stage).unwrap();
        recorder
            .update(|record| record.state = RunState::Failed)
            .unwrap();
        let done = tagged(ALPHA, &token, finished(failed("internal_error", "h1")));
        assert!(s.apply(done, 1, base));
        assert_eq!(s.fallbacks, after, "{note}: live");
        assert_eq!(disk.restarted(), after, "{note}: restarted");
    }
}

#[test]
fn longer_configured_times_still_apply_after_a_fallback() {
    let times = |config: ConfigState| {
        let mut s = ready(&[ALPHA], Instant::now());
        s.config = config;
        s.fallbacks = BTreeSet::from([ALPHA.to_owned()]);
        let config = s.cfg(ALPHA).unwrap();
        (config.quiet, config.min_interval)
    };
    let resident = |quiet, interval| times(resident_config(ALPHA, quiet, interval));
    assert_eq!(resident(2, 5), (secs(60), secs(120)));
    assert_eq!(resident(90, 5), (secs(90), secs(120)));
    assert_eq!(resident(2, 300), (secs(60), secs(300)));
    // A table without the server keeps its own times.
    assert_eq!(times(config(&[ALPHA], 10, 60)), (secs(10), secs(60)));
}

/// Each producer's newest automatic run with a note decides; a manual run never does.
#[test]
fn the_seeded_choice_is_the_newest_automatic_runs_with_a_note() {
    let named = |producer: &str, origin, note| {
        let mut record = noted("r", note);
        record.producer = producer.to_owned();
        record.origin = origin;
        record
    };
    let seeds = seed_from(&[
        named(ALPHA, RunOrigin::Manual, Some("resident: delta")),
        named(ALPHA, RunOrigin::Auto, None),
        named(ALPHA, RunOrigin::Auto, Some("resident: backoff")),
        named(BETA, RunOrigin::Auto, Some("resident: delta")),
        named(BETA, RunOrigin::Auto, Some("resident: backoff")),
        named(ALPHA, RunOrigin::Auto, Some("resident: delta")),
    ]);
    assert_eq!(seeds[ALPHA].fell_back, Some(true));
    assert_eq!(seeds[BETA].fell_back, Some(false));
}
