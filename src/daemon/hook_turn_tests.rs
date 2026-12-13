//! #1375 tests 1 and 2: the hook input, the operation's arguments, the baselines' bounds, and
//! the formatter from canned diff payloads.
use super::*;

fn input(text: &str) -> Option<HookInput> {
    read_input(text.as_bytes())
}

/// Test 1: required and optional fields, the 1 MiB bound, ID validation, and `invalid_input`
/// for malformed JSON, a missing `session_id` or a missing `hook_event_name`.
#[test]
fn hook_input_reads_required_and_optional_fields_within_its_bounds() {
    let claude = input(
        r#"{"session_id":"s-1","hook_event_name":"Stop","prompt_id":"p-1","cwd":"/work/repo",
            "transcript_path":"/t","stop_hook_active":true,"last_assistant_message":"done"}"#,
    )
    .unwrap();
    assert_eq!(
        claude,
        HookInput {
            session: "s-1".into(),
            event: "Stop".into(),
            turn: Some("p-1".into()),
            agent: None,
            cwd: Some("/work/repo".into()),
            stop_hook_active: true,
        }
    );
    assert_eq!(Phase::of_event(&claude.event), Some(Phase::Grade));
    let codex = input(
        r#"{"session_id":"s","hook_event_name":"UserPromptSubmit","turn_id":"t-9","agent_id":null}"#,
    )
    .unwrap();
    assert_eq!(codex.turn.as_deref(), Some("t-9"));
    assert_eq!((codex.agent, codex.cwd), (None, None));
    assert!(!codex.stop_hook_active);
    assert_eq!(Phase::of_event(&codex.event), Some(Phase::Begin));
    assert_eq!(Phase::of_event("SubagentStart"), Some(Phase::Begin));
    assert_eq!(Phase::of_event("SubagentStop"), Some(Phase::Grade));
    assert_eq!(Phase::of_event("PreToolUse"), None);
    let subagent =
        input(r#"{"session_id":"s","hook_event_name":"Stop","agent_id":"a-1"}"#).unwrap();
    assert_eq!(subagent.agent.as_deref(), Some("a-1"));
    assert_eq!(subagent.turn, None, "no turn ID before the first prompt");

    // The whole last message fits: a Stop input just under 1 MiB is read.
    let padded = |pad: usize| {
        format!(
            r#"{{"session_id":"s","hook_event_name":"Stop","last_assistant_message":"{}"}}"#,
            "x".repeat(pad)
        )
    };
    let overhead = padded(0).len();
    assert!(input(&padded(MAX_INPUT_BYTES as usize - overhead)).is_some());
    assert!(input(&padded(MAX_INPUT_BYTES as usize - overhead + 1)).is_none());

    let long = "s".repeat(MAX_ID_BYTES + 1);
    for invalid in [
        String::new(),
        "not json".into(),
        "[]".into(),
        r#"{"hook_event_name":"Stop"}"#.into(),
        r#"{"session_id":"s"}"#.into(),
        r#"{"session_id":7,"hook_event_name":"Stop"}"#.into(),
        r#"{"session_id":"","hook_event_name":"Stop"}"#.into(),
        format!(r#"{{"session_id":"{long}","hook_event_name":"Stop"}}"#),
        "{\"session_id\":\"a\\u0007b\",\"hook_event_name\":\"Stop\"}".into(),
        r#"{"session_id":"s","hook_event_name":"Stop","prompt_id":"é"}"#.into(),
        r#"{"session_id":"s","hook_event_name":"Stop","turn_id":5}"#.into(),
        r#"{"session_id":"s","hook_event_name":"Stop","agent_id":""}"#.into(),
        r#"{"session_id":"s","hook_event_name":"Stop","cwd":"relative/dir"}"#.into(),
        r#"{"session_id":"s","hook_event_name":"Stop","stop_hook_active":"yes"}"#.into(),
    ] {
        assert_eq!(input(&invalid), None, "{invalid:.60}");
    }
}

/// Part 3 (Q6): Claude Code's `SubagentStart` and `SubagentStop` are a subagent's begin and
/// grade, keyed by its `agent_id` with no turn ID; without an `agent_id`, or from Codex, they
/// are `invalid_input`. The main agent's turn keeps its turn ID.
#[test]
fn subagent_events_are_keyed_by_their_agent() {
    let wait = Duration::from_secs(30);
    let read = |event: &str, agent: Option<&str>| {
        let mut value = json!({"session_id": "s", "hook_event_name": event, "prompt_id": "p"});
        if let Some(agent) = agent {
            value["agent_id"] = json!(agent);
        }
        input(&value.to_string()).unwrap()
    };
    let start = turn_args(&read("SubagentStart", Some("a-1")), Client::Claude, wait).unwrap();
    assert_eq!(
        start,
        TurnArgs {
            phase: Phase::Begin,
            session: "s".into(),
            turn: None,
            agent: Some("a-1".into()),
            wait: BEGIN_BOUND,
        }
    );
    let stop = turn_args(&read("SubagentStop", Some("a-1")), Client::Claude, wait).unwrap();
    assert_eq!(
        (stop.phase, stop.turn, stop.wait),
        (Phase::Grade, None, wait)
    );
    assert_eq!(stop.agent.as_deref(), Some("a-1"));
    for (event, agent, client) in [
        ("SubagentStart", None, Client::Claude),
        ("SubagentStop", None, Client::Claude),
        ("SubagentStop", Some("a-1"), Client::Codex),
        ("PreToolUse", None, Client::Claude),
    ] {
        assert_eq!(
            turn_args(&read(event, agent), client, wait),
            None,
            "{event}"
        );
    }
    let main = turn_args(&read("Stop", None), Client::Codex, wait).unwrap();
    assert_eq!((main.turn.as_deref(), main.agent), (Some("p"), None));
}

/// The daemon operation's arguments are closed and bounded, and the daemon's own budget
/// leaves the reply its margin.
#[test]
fn turn_arguments_are_closed_and_bounded() {
    let args = TurnArgs {
        phase: Phase::Grade,
        session: "s".into(),
        turn: Some("p".into()),
        agent: None,
        wait: Duration::from_secs(30),
    };
    assert_eq!(TurnArgs::parse(&args.to_value()).unwrap(), args);
    for invalid in [
        json!({"phase":"grade","session":"s","waitMs":1000,"extra":1}),
        json!({"phase":"done","session":"s","waitMs":1000}),
        json!({"phase":"grade","session":"","waitMs":1000}),
        json!({"phase":"grade","session":"s","waitMs":0}),
        json!({"phase":"grade","session":"s","waitMs":120_001}),
        json!({"phase":"grade","session":"s","turn":"\n","waitMs":1000}),
        json!({"phase":"grade","session":"s"}),
    ] {
        let error = TurnArgs::parse(&invalid).unwrap_err().to_string();
        assert!(error.starts_with("invalid_request: "), "{invalid}: {error}");
    }
    assert_eq!(
        TurnArgs::daemon_budget(Duration::from_secs(30)),
        Duration::from_millis(29_750)
    );
    assert_eq!(
        TurnArgs::daemon_budget(Duration::from_millis(400)),
        Duration::from_millis(300)
    );
}

fn pin(revision: u64) -> IndexPin {
    IndexPin {
        index_generation: uuid::Uuid::from_u128(7),
        index_revision: revision,
    }
}

fn key(session: &str) -> TurnKey {
    TurnKey {
        session: session.into(),
        agent: String::new(),
        checkout: "k".into(),
    }
}

fn begin(
    baselines: &mut TurnBaselines,
    session: &str,
    turn: Option<&str>,
    at: u64,
    now: Instant,
) -> u64 {
    let ticket = baselines.start(key(session), now).0;
    assert_eq!(
        baselines.begin(
            &key(session),
            ticket,
            turn.map(str::to_owned),
            pin(at),
            None,
            None,
            now
        ),
        Some(false)
    );
    ticket
}

/// #1536: a begin hands back the baseline it replaces, and those its expiry drops, for its
/// caller to drop once it no longer holds the registry's lock.
#[test]
fn a_begin_hands_back_the_baselines_it_drops() {
    let now = Instant::now();
    let mut baselines = TurnBaselines::default();
    begin(&mut baselines, "s", Some("p1"), 1, now);
    let (_, released) = baselines.start(key("s"), now);
    let pins = |released: Vec<Baseline>| released.iter().map(|b| b.pin).collect::<Vec<_>>();
    assert_eq!(pins(released), [pin(1)]);
    begin(&mut baselines, "e", Some("p"), 2, now);
    let (_, released) = baselines.start(key("x"), now + BASELINE_IDLE);
    assert_eq!(
        pins(released),
        [pin(2)],
        "expired, and the replaced key had none"
    );
    assert_eq!(baselines.len(), 1);
}

/// A value whose drop waits at a gate, and counts drops.
struct Held {
    gate: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    dropped: Arc<std::sync::atomic::AtomicUsize>,
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some((reached, gate)) = self.gate.take() {
            let _ = reached.send(());
            let _ = gate.recv_timeout(crate::testing::HANG_BACKSTOP);
        }
        self.dropped
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// #1536 (review): while the releasing thread is stalled on one value, at most
/// [`RELEASE_QUEUE`] more wait for it; every later release is dropped by its caller at once.
/// Once the thread resumes, it drops what waited.
#[test]
fn releases_past_the_queue_are_dropped_by_their_caller() {
    use std::sync::atomic::Ordering;
    let releaser = Releaser::new(RELEASE_QUEUE);
    let dropped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let held = |gate| Held {
        gate,
        dropped: dropped.clone(),
    };
    let (reached_tx, reached) = std::sync::mpsc::channel();
    let (open, gate) = std::sync::mpsc::channel();
    releaser.release(held(Some((reached_tx, gate))));
    reached
        .recv_timeout(crate::testing::HANG_BACKSTOP)
        .expect("the thread drops the first value");
    for _ in 0..10 {
        releaser.release(held(None));
        assert!(releaser.outstanding() <= RELEASE_QUEUE + 1);
    }
    assert_eq!(releaser.outstanding(), RELEASE_QUEUE + 1);
    assert_eq!(dropped.load(Ordering::Acquire), 10 - RELEASE_QUEUE);
    open.send(()).unwrap();
    let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
    while releaser.outstanding() > 0 {
        assert!(Instant::now() < deadline, "the thread drops what waited");
        std::thread::yield_now();
    }
    assert_eq!(dropped.load(Ordering::Acquire), 11);
}

/// A baseline is found only for its own turn ID; it expires an hour after it was last used;
/// and the 33rd key evicts the one used least recently.
#[test]
fn baselines_match_turns_expire_and_evict() {
    let start = Instant::now();
    let mut baselines = TurnBaselines::default();
    begin(&mut baselines, "s", Some("p1"), 3, start);
    assert!(baselines.baseline(&key("s"), Some("p2"), start).is_none());
    assert!(baselines.baseline(&key("s"), None, start).is_none());
    assert!(
        baselines
            .baseline(&key("other"), Some("p1"), start)
            .is_none()
    );
    let found = baselines.baseline(&key("s"), Some("p1"), start).unwrap();
    assert_eq!((found.pin, found.reported), (pin(3), vec![]));

    let later = start + Duration::from_secs(30 * 60);
    assert!(baselines.baseline(&key("s"), Some("p1"), later).is_some());
    assert_eq!(baselines.next_expiry(), Some(later + BASELINE_IDLE));
    baselines.expire(later + BASELINE_IDLE - Duration::from_millis(1));
    assert_eq!(baselines.len(), 1);
    baselines.expire(later + BASELINE_IDLE);
    assert!(baselines.is_empty());
    assert_eq!(baselines.next_expiry(), None);

    for n in 0..MAX_BASELINES {
        begin(
            &mut baselines,
            &format!("s{n}"),
            None,
            1,
            start + Duration::from_secs(n as u64),
        );
    }
    // s0 is used again, so s1 is now the least recently used.
    let at = start + Duration::from_secs(100);
    assert!(baselines.baseline(&key("s0"), None, at).is_some());
    begin(&mut baselines, "new", None, 1, at);
    assert_eq!(baselines.len(), MAX_BASELINES);
    assert!(baselines.baseline(&key("s1"), None, at).is_none());
    assert!(baselines.baseline(&key("s0"), None, at).is_some());
    assert!(baselines.baseline(&key("new"), None, at).is_some());
}

/// `trellis doctor`'s status (#1375): the checkout's recorded baselines and its newest grade,
/// read without expiring anything.
#[test]
fn status_counts_a_checkouts_live_baselines_and_its_newest_grade() {
    let start = Instant::now();
    let mut baselines = TurnBaselines::default();
    let checkout = key("a").checkout;
    assert_eq!(baselines.status(&checkout, start), (0, None));
    begin(&mut baselines, "a", Some("p1"), 3, start);
    begin(&mut baselines, "b", Some("p1"), 3, start);
    // A begin still in flight has recorded nothing, and another checkout's doesn't count.
    let _in_flight = baselines.start(key("c"), start).0;
    let mut elsewhere = key("d");
    elsewhere.checkout = "other".into();
    let ticket = baselines.start(elsewhere.clone(), start).0;
    assert!(
        baselines
            .begin(&elsewhere, ticket, None, pin(3), None, None, start)
            .is_some()
    );
    assert_eq!(baselines.status(&checkout, start), (2, None));
    let graded = start + Duration::from_secs(5);
    assert!(baselines.baseline(&key("a"), Some("p1"), graded).is_some());
    let now = graded + Duration::from_secs(7);
    assert_eq!(
        baselines.status(&checkout, now),
        (2, Some(Duration::from_secs(7)))
    );
    // Past its idle expiry a baseline no longer counts, though nothing was swept.
    let late = start + BASELINE_IDLE;
    assert_eq!(baselines.status(&checkout, late), (1, Some(late - graded)));
    assert_eq!(baselines.len(), 4);
}

/// A begin drops the key's baseline before it can fail: a begin that never records (it timed
/// out, or was refused) leaves no baseline, even for turns without IDs, which would otherwise
/// match the previous turn's. Of two overlapping begins, only the later one records.
#[test]
fn a_begin_that_does_not_record_leaves_no_baseline() {
    let now = Instant::now();
    let mut baselines = TurnBaselines::default();
    begin(&mut baselines, "s", None, 3, now);
    assert!(baselines.baseline(&key("s"), None, now).is_some());
    // The next turn's begin starts, then fails before it records.
    let _failed = baselines.start(key("s"), now).0;
    assert_eq!(baselines.baseline(&key("s"), None, now), None);

    let earlier = baselines.start(key("s"), now).0;
    let later = baselines.start(key("s"), now).0;
    assert_eq!(
        baselines.begin(&key("s"), earlier, None, pin(4), None, None, now),
        None
    );
    assert_eq!(baselines.baseline(&key("s"), None, now), None);
    assert!(
        baselines
            .begin(&key("s"), later, None, pin(5), None, None, now)
            .is_some()
    );
    assert_eq!(
        baselines.baseline(&key("s"), None, now).unwrap().pin,
        pin(5)
    );
}

/// Each distinct result is reported at most once a turn: A, B and A again is a repeat the
/// second time, and past [`MAX_REPORTED`] distinct results every result is a repeat. A new
/// turn starts afresh.
#[test]
fn a_result_is_reported_at_most_once_a_turn() {
    let now = Instant::now();
    let mut baselines = TurnBaselines::default();
    let first = begin(&mut baselines, "s", Some("p1"), 3, now);
    let mut reported =
        |ticket: u64, digest: &str| baselines.reported(&key("s"), ticket, digest.into(), now);
    assert!(!reported(first, "A"));
    assert!(reported(first, "A"));
    assert!(!reported(first, "B"));
    assert!(reported(first, "A"), "A -> B -> A is a repeat");
    assert!(reported(first, "B"));
    for n in 2..MAX_REPORTED {
        assert!(!reported(first, &format!("d{n}")));
    }
    assert!(
        reported(first, "one too many"),
        "the cap bounds a turn's continuations"
    );
    let second = begin(&mut baselines, "s", Some("p2"), 4, now);
    assert!(!baselines.reported(&key("s"), second, "A".into(), now));
    assert!(baselines.reported(&key("s"), second, "A".into(), now));
}

/// A grade still in flight when the next turn began is stale: it is never a repeat, and it
/// never adds to the successor's history, even when both turns have no ID and start at the
/// same pin, so the successor's first report of the same result still reaches the agent.
#[test]
fn a_stale_grade_leaves_the_next_turns_history_alone() {
    let now = Instant::now();
    let mut baselines = TurnBaselines::default();
    let old = begin(&mut baselines, "s", None, 3, now);
    let snapshot = baselines.baseline(&key("s"), None, now).unwrap();
    assert_eq!(snapshot.ticket, old);
    let new = begin(&mut baselines, "s", None, 3, now);
    assert_eq!(
        baselines.baseline(&key("s"), None, now).unwrap().pin,
        snapshot.pin
    );
    assert!(!baselines.reported(&key("s"), snapshot.ticket, "A".into(), now));
    assert!(!baselines.reported(&key("s"), snapshot.ticket, "A".into(), now));
    assert!(
        !baselines.reported(&key("s"), new, "A".into(), now),
        "the successor reports A once"
    );
    assert!(baselines.reported(&key("s"), new, "A".into(), now));
}

/// A canned #1373 diff payload with `new`, `fixed` and `unconfirmed` rows.
fn diff(new: Vec<Value>, fixed: Vec<Value>, unconfirmed: usize, exceptions: usize) -> Value {
    json!({
        "rulesDiffVersion": "rules-diff:v1",
        "indexGeneration": "g", "indexRevision": 1012,
        "base": {"indexGeneration": "g", "indexRevision": 1007},
        "counts": {"new": new.len(), "fixed": fixed.len(), "unconfirmed": unconfirmed,
            "unchanged": 0, "exceptions": exceptions},
        "new": new, "fixed": fixed,
        "unconfirmed": vec![json!({}); unconfirmed],
        "exceptions": vec![json!({}); exceptions],
    })
}

fn change(source: &str, destination: Value, source_layer: &str, destination_layer: Value) -> Value {
    json!({
        "rule": "$layers",
        "source": {"language": "rust", "path": source},
        "destination": destination,
        "sid": null,
        "sourceLayer": source_layer,
        "destinationLayer": destination_layer,
        "sample": {"path": source, "lines": {"start": 12, "end": 12},
            "spelling": "crate::ui::view::render"},
    })
}

fn upward() -> Value {
    change(
        "src/domain/order.rs",
        json!({"language": "rust", "path": "src/ui/view.rs"}),
        "domain",
        json!("ui"),
    )
}

fn checked(diff: &Value, repeat: bool) -> Value {
    let mut report = summarize(diff).unwrap();
    report["repeat"] = json!(repeat);
    json!({"outcome": "checked", "report": report})
}

/// Test 2: silence when `new` and `fixed` are empty, including unconfirmed-only and
/// exceptions-only results.
#[test]
fn nothing_new_or_fixed_is_silent() {
    for empty in [
        diff(vec![], vec![], 0, 0),
        diff(vec![], vec![], 3, 0),
        diff(vec![], vec![], 0, 2),
    ] {
        assert_eq!(summarize(&empty), None, "{empty}");
    }
    for client in [Client::Claude, Client::Codex] {
        for fail_on in [FailOn::None, FailOn::New] {
            let silent = json!({"outcome": "checked", "report": null});
            assert_eq!(envelope(&silent, client, fail_on, "Stop", 30), None);
            let recorded = json!({"outcome": "recorded", "indexRevision": 3});
            assert_eq!(envelope(&recorded, client, fail_on, "Stop", 30), None);
            let no_rules = not_checked(Reason::RulesNotFound, None);
            assert_eq!(envelope(&no_rules, client, fail_on, "Stop", 30), None);
        }
    }
}

/// Test 2: the report text names the file pair, layers, rule and sample, and the envelope is
/// each client's: Claude's `additionalContext` in report mode, a block for Codex and for
/// `--fail-on new`, and a user-only `systemMessage` for fixed-only results.
#[test]
fn reports_use_each_clients_envelope() {
    let added = diff(vec![upward()], vec![], 2, 0);
    let text = report_text(&summarize(&added).unwrap());
    assert_eq!(
        text,
        "Trellis: this turn added 1 architecture deviation (rules at index revision 1012, turn start 1007).\n\
         - new: `src/domain/order.rs` (layer `domain`) -> `src/ui/view.rs` (layer `ui`), rule `$layers`, at `src/domain/order.rs:12` `crate::ui::view::render`\n\
         2 changes unconfirmed (evidence is catching up).\n\
         Fix the reference, or ask for a reviewed exception in .trellis/rules.toml. trellis_rules_explain explains a row."
    );
    let outcome = checked(&added, false);
    assert_eq!(
        envelope(&outcome, Client::Claude, FailOn::None, "Stop", 30),
        Some(json!({"hookSpecificOutput": {"hookEventName": "Stop", "additionalContext": text}}))
    );
    let block = Some(json!({"decision": "block", "reason": text}));
    assert_eq!(
        envelope(&outcome, Client::Codex, FailOn::None, "Stop", 30),
        block
    );
    assert_eq!(
        envelope(&outcome, Client::Claude, FailOn::New, "Stop", 30),
        block
    );
    assert_eq!(
        envelope(&outcome, Client::Codex, FailOn::New, "Stop", 30),
        block
    );

    let fixed = diff(vec![], vec![upward()], 0, 0);
    let fixed_text = report_text(&summarize(&fixed).unwrap());
    assert!(
        fixed_text.starts_with("Trellis: this turn fixed 1 architecture deviation (")
            && fixed_text.contains("\n- fixed: `src/domain/order.rs`")
            && !fixed_text.contains("Fix the reference"),
        "{fixed_text}"
    );
    for client in [Client::Claude, Client::Codex] {
        for fail_on in [FailOn::None, FailOn::New] {
            assert_eq!(
                envelope(&checked(&fixed, false), client, fail_on, "Stop", 30),
                Some(json!({"systemMessage": fixed_text}))
            );
        }
    }
    let both = diff(vec![upward()], vec![upward()], 0, 0);
    assert!(
        report_text(&summarize(&both).unwrap())
            .starts_with("Trellis: this turn added 1 architecture deviation and fixed 1 (")
    );
}

/// Test 2 (repeats): the same result again is silent in report mode; with `--fail-on new` it
/// lets the turn stop with a user-only reminder.
#[test]
fn a_repeated_result_is_silent_or_a_reminder() {
    let repeat = checked(&diff(vec![upward(), upward()], vec![], 0, 0), true);
    for client in [Client::Claude, Client::Codex] {
        assert_eq!(envelope(&repeat, client, FailOn::None, "Stop", 30), None);
        assert_eq!(
            envelope(&repeat, client, FailOn::New, "Stop", 30),
            Some(
                json!({"systemMessage": "Trellis: 2 new architecture deviations remain this turn."})
            )
        );
    }
    let fixed_repeat = checked(&diff(vec![], vec![upward()], 0, 0), true);
    assert_eq!(
        envelope(&fixed_repeat, Client::Claude, FailOn::New, "Stop", 30),
        None
    );
}

/// Test 2 (not checked): every reason but `rules_not_found` is a user-only line.
#[test]
fn not_checked_outcomes_are_user_only_lines() {
    let shown = |reason, detail: Option<&str>| {
        envelope(
            &not_checked(reason, detail.map(str::to_owned)),
            Client::Codex,
            FailOn::New,
            "Stop",
            7,
        )
    };
    let line = |text: &str| {
        Some(
            json!({"systemMessage": format!("Trellis: architecture not checked this turn ({text}).")}),
        )
    };
    assert_eq!(
        shown(Reason::Building, None),
        line("rules still being computed")
    );
    assert_eq!(shown(Reason::Timeout, None), line("timed out after 7 s"));
    assert_eq!(
        shown(Reason::OutcomeUnknown, None),
        line("timed out after 7 s")
    );
    assert_eq!(
        shown(Reason::DaemonUnavailable, None),
        line("daemon not running")
    );
    assert_eq!(shown(Reason::NoBaseline, None), line("no turn baseline"));
    assert_eq!(
        shown(Reason::InvalidRules, Some(".trellis/rules.toml:3:1")),
        line("invalid rules at `.trellis/rules.toml:3:1`")
    );
    assert_eq!(
        shown(Reason::Failed, Some("store_unavailable")),
        line("check failed: `store_unavailable`")
    );
    for reason in Reason::ALL {
        assert_eq!(Reason::parse(reason.code()), Some(reason));
        let printed = shown(reason, None);
        if reason == Reason::RulesNotFound {
            assert_eq!(printed, None);
        } else {
            let printed = printed.unwrap();
            assert_eq!(
                printed.as_object().unwrap().len(),
                1,
                "user-only: {printed}"
            );
            assert!(printed["systemMessage"].is_string());
        }
    }
    assert_eq!(
        Reason::of_error("index_not_ready: indexing"),
        Reason::IndexNotReady
    );
    assert_eq!(Reason::of_error("storage_busy: x"), Reason::Timeout);
    assert_eq!(Reason::of_error("rules_not_found"), Reason::RulesNotFound);
    assert_eq!(Reason::of_error("something else: x"), Reason::Failed);
}

/// Test 2 (bounds): at most 20 rows and 4 KiB, then "and N more" from the counts; repository
/// strings lose control characters and backticks and are cut to their bounds; destinations are
/// rendered by kind.
#[test]
fn reports_are_capped_and_sanitized() {
    let many: Vec<Value> = (0..45)
        .map(|n| {
            change(
                &format!("src/domain/file{n}.rs"),
                json!({"language": "rust", "path": "src/ui/view.rs"}),
                "domain",
                json!("ui"),
            )
        })
        .collect();
    let report = summarize(&diff(many.clone(), vec![upward()], 0, 0)).unwrap();
    assert_eq!(report["new"].as_array().unwrap().len(), MAX_ROWS);
    assert_eq!(report["fixed"].as_array().unwrap().len(), 0);
    let text = report_text(&report);
    assert_eq!(
        text.lines()
            .filter(|line| line.starts_with("- new:"))
            .count(),
        20
    );
    assert!(text.contains("\n- and 26 more.\n"), "{text}");
    assert!(text.len() <= MAX_REPORT_BYTES);

    // Long untrusted strings: the byte cap holds, and the rest is "and N more".
    let hostile: Vec<Value> = (0..20)
        .map(|n| {
            let mut row = change(
                &format!("src/{n}/\u{1b}[31m`evil`\n{}.rs", "d".repeat(400)),
                json!({"language": "rust", "path": "x".repeat(400)}),
                "domain",
                json!("ui"),
            );
            row["sample"]["spelling"] = json!(format!("{}\u{7}", "s".repeat(500)));
            row
        })
        .collect();
    let text = report_text(&summarize(&diff(hostile, vec![], 0, 0)).unwrap());
    assert!(text.len() <= MAX_REPORT_BYTES, "{}", text.len());
    assert!(
        !text.chars().any(|c| c.is_control() && c != '\n'),
        "{text:?}"
    );
    assert!(
        !text.contains("`evil`") && text.contains("[31m'evil'd"),
        "{text}"
    );
    let shown = text
        .lines()
        .filter(|line| line.starts_with("- new:"))
        .count();
    assert!((1..20).contains(&shown), "{shown}");
    assert!(
        text.contains(&format!("- and {} more.", 20 - shown)),
        "{text}"
    );
    for line in text.lines().filter(|line| line.starts_with("- new:")) {
        let spelling = line.rsplit(' ').next().unwrap();
        assert!(spelling.len() <= MAX_SPELLING_BYTES + 2, "{spelling}");
        assert!(line.contains('…'), "{line}");
    }

    // Destinations by kind.
    let mut package = upward();
    package["destination"] = json!({"kind": "externalPackage", "language": "rust", "package": "sqlx", "standardLibrary": false});
    package["destinationLayer"] = Value::Null;
    let mut endpoint = upward();
    endpoint["rule"] = json!("api-access");
    endpoint["destination"] =
        json!({"kind": "endpoint", "method": "GET", "pathTemplate": "/orders/{id}"});
    let mut unassigned = upward();
    unassigned["rule"] = json!("$unassigned");
    unassigned["destination"] = Value::Null;
    unassigned["sourceLayer"] = Value::Null;
    unassigned["sample"] = Value::Null;
    let text =
        report_text(&summarize(&diff(vec![package, endpoint, unassigned], vec![], 0, 0)).unwrap());
    let rows: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("- new:"))
        .collect();
    assert!(
        rows[0].contains("(layer `domain`) -> package `sqlx`, rule `$layers`"),
        "{text}"
    );
    assert!(
        rows[1].contains("-> `GET /orders/{id}`, rule `api-access`"),
        "{text}"
    );
    assert_eq!(
        rows[2],
        "- new: `src/domain/order.rs` in no layer, rule `$unassigned`"
    );
}

/// The digest is the result's identities: the same changes give the same digest, whatever
/// their counts of unconfirmed or unchanged rows; another change gives another.
#[test]
fn the_digest_is_the_new_and_fixed_identities() {
    let one = diff(vec![upward()], vec![], 0, 0);
    let mut same = diff(vec![upward()], vec![], 4, 1);
    same["new"][0]["sample"]["lines"]["start"] = json!(30);
    assert_eq!(digest(&one), digest(&same));
    let mut other = upward();
    other["source"]["path"] = json!("src/domain/other.rs");
    assert_ne!(digest(&one), digest(&diff(vec![other], vec![], 0, 0)));
    assert_ne!(digest(&one), digest(&diff(vec![], vec![upward()], 0, 0)));
}
