//! #2182: every order in which two Explore questions, the owner's turns, worker steps, edits,
//! retries and the end of the checkout can follow each other. The moves call the owner's own
//! functions on `OwnerState`, as the product does under its lock; what happens between two of
//! them is free.

use super::*;
use std::collections::{HashSet, VecDeque};

const HEADS: [(u64, &str); 2] = [(1, "a"), (1, "b")];
const EDITED: [(u64, &str); 2] = [(1, "a"), (2, "a")];

#[derive(Clone)]
enum Call {
    New,
    /// Counted, as `architecture_reads` is before the read.
    Began(u64),
    /// Its core is missing. The first wait has not begun.
    Read(ArchitectureBuilding),
    Waits(ArchitectureBuilding, u64),
    /// It reads again after this wait.
    Rereads(ArchitectureBuilding),
    Done,
}

#[derive(Clone)]
enum Owner {
    Idle,
    Began(u64),
    Reads(u64, u64),
    Read(u64, Live),
    Builds(u64, CoreKey),
    Judges(u64, CoreKey, &'static str),
}

#[derive(Clone)]
struct World {
    state: OwnerState,
    start: Instant,
    /// Every head has a queued catch-up.
    catchup: bool,
    heads: [(u64, &'static str); 2],
    disk: usize,
    calls: [Call; 2],
    owner: Owner,
    step: Option<Live>,
    /// The accepted request that has not ended, `reads` then, and `reads` before the latest
    /// question for it read.
    accepted: Option<(CoreKey, u64, u64)>,
    /// Failed attempts at what the owner last read, in its present series.
    failed: u32,
    /// An attempt failed, and its retry is not due yet.
    resting: bool,
}

const STOPPED: &str = "cancelled: test";
const BUSY: &str = "storage_busy: SQLite lock contention";
const FAULT: &str = "an ordinary fault";
const KEPT: &str = "bounded_work: test";

impl World {
    fn new(heads: [(u64, &'static str); 2], catchup: bool) -> Self {
        Self {
            state: OwnerState {
                thread_started: true,
                ..OwnerState::default()
            },
            start: Instant::now(),
            catchup,
            heads,
            disk: 0,
            calls: [Call::New, Call::New],
            owner: Owner::Idle,
            step: None,
            accepted: None,
            failed: 0,
            resting: false,
        }
    }

    fn key(&self) -> CoreKey {
        let (revision, rules) = self.heads[self.disk];
        CoreKey {
            pin: IndexPin {
                index_generation: uuid::Uuid::nil(),
                index_revision: revision,
            },
            rules_hash: Some(rules.into()),
        }
    }

    /// The head and rules as a read that begins and ends now finds them.
    fn read(&mut self) -> Live {
        self.state.reads += 1;
        self.seen(self.state.reads)
    }

    fn seen(&self, read: u64) -> Live {
        Live {
            key: self.key(),
            unreadable: false,
            specifiers: Vec::new(),
            read,
        }
    }

    /// Note what the owner told a question: `building` must have work behind it.
    fn told(&mut self, now: &ArchitectureBuilding) {
        if self.state.runs(now) {
            return;
        }
        assert!(!self.state.shutdown, "nothing can build it");
        let key = CoreKey {
            pin: now.pin,
            rules_hash: now.rules.core_rules().hash().map(str::to_owned),
        };
        let request = self.state.request.as_ref().expect("nothing is asked for");
        assert_eq!(request.key, key, "something else is asked for");
        let read = now.since.unwrap();
        match &mut self.accepted {
            Some((accepted, _, latest)) => {
                assert_eq!(*accepted, key, "an accepted request is lost");
                *latest = read.max(*latest);
            }
            None => self.accepted = Some((key, request.since, read)),
        }
    }

    fn ask(&mut self, call: usize, missing: ArchitectureBuilding, asked: u64) {
        let (answer, _) = self.state.request(&missing, asked, |_| true);
        self.calls[call] = match answer {
            Missing::Building(_) => {
                self.told(&missing);
                Call::Waits(missing, asked)
            }
            Missing::Unread => Call::Waits(missing, asked),
            Missing::Failed(_) => Call::Done,
            Missing::Answered | Missing::Replaced => Call::Rereads(missing),
        };
    }

    /// Whether the owner knows of a newer head or rules file than `waited`, whose core is
    /// missing and can be built: then a call at its deadline must get `building`.
    fn can_answer(&self, waited: &ArchitectureBuilding) -> bool {
        let state = &self.state;
        let Some(live) = &state.live else {
            return false;
        };
        let newer = live.key.pin.index_revision > waited.pin.index_revision
            || (live.key.pin == waited.pin
                && WantedRules::Exactly(live.key.rules_hash.clone()) != waited.rules
                && live.read > waited.since.unwrap());
        let free = state
            .request
            .as_ref()
            .is_none_or(|request| request.key == live.key);
        let ended = state.spent.is_some() || state.published.iter().any(|p| p.key == live.key);
        let runs = state.building_live();
        newer && (free || runs) && !ended && !state.shutdown
    }

    fn end_turn(&mut self, turn: u64) {
        let declined = self.state.declined.as_ref().map(|(turn, _)| *turn);
        self.state.settle_turn(turn);
        let after = self.state.declined.as_ref().map(|(turn, _)| *turn);
        // A released checkout builds nothing more.
        let ended = self.state.shutdown || after == declined;
        assert!(ended, "a turn without a fault dropped a request");
        self.state.stepping = false;
        self.owner = Owner::Idle;
    }

    /// Every next move by name.
    fn moves(&self) -> Vec<(String, Self)> {
        let mut moves = Vec::new();
        let mut add = |name: &str, apply: &dyn Fn(&mut Self)| {
            let mut next = self.clone();
            apply(&mut next);
            moves.push((name.to_owned(), next));
        };
        // A revision is not published twice; a rules file can come back.
        if self.disk == 0 || self.heads[0].0 == self.heads[1].0 {
            add("edit", &|w| w.disk = 1 - w.disk);
        }
        if !self.state.shutdown {
            add("the checkout is released", &|w| w.state.shutdown = true);
        }
        if self.state.retry_at.is_some_and(|at| at > self.start) {
            add("the retry is due", &|w| {
                w.state.retry_at = Some(w.start);
                w.resting = false;
            });
        }
        for call in 0..2 {
            let name = |what: &str| format!("question {call} {what}");
            match &self.calls[call] {
                Call::New => add(&name("begins"), &|w| {
                    w.calls[call] = Call::Began(w.state.reads);
                }),
                Call::Began(since) => add(&name("reads"), &|w| {
                    let key = w.key();
                    w.calls[call] = Call::Read(ArchitectureBuilding {
                        pin: key.pin,
                        progress: None,
                        rules: WantedRules::Exactly(key.rules_hash),
                        proposal: None,
                        since: Some(*since),
                        mappings: None,
                    });
                }),
                Call::Read(missing) => add(&name("asks"), &|w| {
                    w.ask(call, missing.clone(), w.state.reads);
                }),
                Call::Waits(missing, asked) => {
                    add(&name("wakes"), &|w| w.ask(call, missing.clone(), *asked));
                    add(&name("leaves"), &|w| w.calls[call] = Call::Done);
                    add(&name("waits no longer"), &|w| {
                        // Its request stays. Without one it reads again.
                        let (answer, _) = w.state.request(missing, *asked, |_| true);
                        w.calls[call] = match answer {
                            Missing::Building(_) => {
                                w.told(missing);
                                Call::Done
                            }
                            Missing::Failed(_) => Call::Done,
                            _ => Call::Rereads(missing.clone()),
                        };
                    });
                }
                Call::Rereads(waited) => {
                    add(&name("begins again"), &|w| {
                        w.calls[call] = Call::Began(w.state.reads);
                    });
                    add(&name("is at its deadline"), &|w| {
                        let need = |_: RulesFile<'_>| CoreNeed::Exact;
                        let can_answer = w.can_answer(waited);
                        let (answer, _) = w.state.overdue(waited, None, need, true);
                        let answers = matches!(answer, Some(Overdue::Building(_)));
                        assert_eq!(answers, can_answer, "at the deadline");
                        if let Some(Overdue::Building(now)) = answer {
                            w.told(&now);
                        }
                        w.calls[call] = Call::Done;
                    });
                }
                Call::Done => {}
            }
        }
        match &self.step {
            None if !self.state.shutdown => add("a step reads", &|w| w.step = Some(w.read())),
            None => {}
            Some(_) => add("the step records", &|w| {
                let live = w.step.take().unwrap();
                if w.state.step_read(live) {
                    if w.state.retry_at.is_none() && w.state.running.is_none() {
                        // Its own new series.
                        w.failed = 0;
                    }
                    w.state.ask();
                }
            }),
        }
        match &self.owner {
            Owner::Idle => {
                let due =
                    self.state.hinted || self.state.retry_at.is_some_and(|at| at <= self.start);
                if due && !self.state.shutdown {
                    add("a turn begins", &|w| {
                        assert!(!w.resting, "a retry starts early");
                        w.owner = Owner::Began(w.state.begin_turn(w.start).unwrap());
                    });
                }
            }
            Owner::Began(turn) => {
                add("the turn is admitted", &|w| {
                    w.state.reads += 1;
                    w.owner = Owner::Reads(*turn, w.state.reads);
                });
                add("the turn fails to get a lease", &|w| {
                    w.state.decline(*turn, not_taken());
                    w.end_turn(*turn);
                });
            }
            Owner::Reads(turn, read) => {
                add("the turn reads", &|w| {
                    w.owner = Owner::Read(*turn, w.seen(*read));
                });
                for fault in [BUSY, FAULT] {
                    add(&format!("the turn's read fails: {fault}"), &|w| {
                        let error = anyhow::anyhow!(fault);
                        let later = w.state.live.as_ref().is_some_and(|live| live.read > *read);
                        let left = w.state.retries < CONTENTION_RETRIES;
                        w.resting = fault == BUSY && !later && left;
                        w.state.look_failed(*turn, *read, &error);
                        w.end_turn(*turn);
                    });
                }
            }
            Owner::Read(turn, live) => add("the turn chooses", &|w| w.choose(*turn, live.clone())),
            Owner::Builds(turn, key) => {
                add("the build ends", &|w| {
                    let live = w.read();
                    let current = live.key == *key;
                    w.state.observe(live);
                    let end = if current { KEPT } else { STOPPED };
                    w.owner = Owner::Judges(*turn, key.clone(), end);
                });
                for fault in [BUSY, FAULT] {
                    add(&format!("the build fails: {fault}"), &|w| {
                        w.owner = Owner::Judges(*turn, key.clone(), fault);
                    });
                }
            }
            Owner::Judges(turn, key, end) => add("the build is judged", &|w| {
                let (ended, moved) = w
                    .state
                    .end_build::<Arc<ArchitectureCore>>(key, Err(anyhow::anyhow!(*end)));
                w.state.settle_build(key.clone(), Vec::new(), ended, moved);
                if let Some(later) = &mut w.state.later {
                    // Its minutes are no move: a slow host must not make it due.
                    later.due += Duration::from_secs(24 * 60 * 60);
                }
                if moved {
                    let charged = w.state.retry_at.is_some() || w.state.spent.is_some();
                    assert!(!charged, "another state's failure is charged");
                }
                if !moved && [BUSY, FAULT].contains(end) {
                    w.failed += 1;
                    if w.state.spent.is_none() && w.state.live_answer().is_none() {
                        w.resting = true;
                    }
                }
                w.end_turn(*turn);
            }),
        }
        moves
    }

    fn choose(&mut self, turn: u64, live: Live) {
        let key = live.key.clone();
        let changes = self.state.live.as_ref().map(|live| &live.key) != Some(&key);
        let catchup = self.catchup.then_some(key.pin);
        let chosen = self.state.choose_head(live, catchup, 0, true);
        if !chosen.is_some_and(|turn| turn.build) {
            return self.end_turn(turn);
        }
        if changes {
            (self.failed, self.resting) = (0, false);
        }
        // A failure that may pass is built again once its rules file returns (#1877).
        let answer = self.state.live_answer();
        assert!(
            answer.is_none_or(|published| published.report_once),
            "built without a reason"
        );
        if self.catchup {
            let request = self.state.request.as_ref().map(|request| &request.key);
            assert_eq!(request, Some(&key), "built unasked");
        }
        assert!(
            self.failed <= CONTENTION_RETRIES,
            "a used-up series goes on"
        );
        self.state.running = Some(Running {
            pin: key.pin,
            rules_hash: key.rules_hash.clone(),
            progress: None,
            base_cancelled: None,
            specifiers: Vec::new(),
        });
        self.owner = Owner::Builds(turn, key);
    }

    fn last_read(&self) -> Option<(CoreKey, u64)> {
        let live = self.state.live.as_ref()?;
        Some((live.key.clone(), live.read))
    }

    /// This one move, checked.
    fn play(&mut self, name: &str) {
        let before = self.last_read();
        let next = self.moves().into_iter().find(|(move_, _)| move_ == name);
        *self = next.unwrap_or_else(|| panic!("no move {name}")).1;
        self.check(before);
    }

    /// What must hold after every move. `before` is what the owner last read until then.
    fn check(&mut self, before: Option<(CoreKey, u64)>) {
        let (live, read) = self.last_read().unzip();
        let (before, earlier) = before.unzip();
        assert!(read >= earlier, "an earlier read replaces a later one");
        if live != before {
            (self.failed, self.resting) = (0, false);
        }
        assert!(!(self.state.hinted && self.state.retry_at.is_some()));
        let Some((key, since, latest)) = &self.accepted else {
            return;
        };
        let state = &self.state;
        let current = live.as_ref() == Some(key);
        let later = state.live.as_ref().is_some_and(|live| {
            // Revisions only grow; rules files can come back.
            live.key.pin.index_revision > key.pin.index_revision
                || (live.key.pin == key.pin && live.read > *latest)
        });
        let ended = state.shutdown
            || state.published.iter().any(|p| p.key == *key)
            || (state.spent.is_some() && current)
            || state
                .declined
                .as_ref()
                .is_some_and(|(turn, _)| turn > since)
            || (later && !current);
        let kept = state
            .request
            .as_ref()
            .is_some_and(|request| request.key == *key);
        if ended {
            assert!(!(kept && later && !current), "an outdated request stays");
            self.accepted = None;
            return;
        }
        assert!(kept, "an accepted request is lost");
        assert!(state.pending(), "nobody works on an accepted request");
    }

    /// With nothing more happening but the owner's own work, no question waits for ever.
    fn settles(mut self) {
        for _ in 0..40 {
            let waits = (0..2).find(|call| matches!(self.calls[*call], Call::Waits(..)));
            let Some(call) = waits else { return };
            let quiet = [
                "the retry is due",
                "a turn",
                "the turn",
                "the build is judged",
                "the build ends",
            ];
            let next = self.moves().into_iter().find(|(name, _)| {
                quiet.iter().any(|quiet| name.starts_with(quiet)) && !name.contains("fails")
            });
            match next {
                Some((_, next)) => {
                    let before = self.last_read();
                    self = next;
                    self.check(before);
                }
                None => {
                    let Call::Waits(missing, asked) = self.calls[call].clone() else {
                        unreachable!()
                    };
                    self.ask(call, missing, asked);
                }
            }
        }
        panic!("a question waits for ever");
    }

    /// Two worlds with the same fingerprint go on alike: counts matter only by their order.
    fn fingerprint(&self) -> Vec<u64> {
        let state = &self.state;
        let id = |key: &CoreKey| {
            let second = u64::from(key.rules_hash.as_deref() == Some("b"));
            key.pin.index_revision * 2 + second
        };
        let of = |key: Option<&CoreKey>| key.map_or(0, id);
        let building = |b: &ArchitectureBuilding| {
            id(&CoreKey {
                pin: b.pin,
                rules_hash: b.rules.core_rules().hash().map(str::to_owned),
            })
        };
        let mut counts = vec![state.reads];
        let mut print = vec![
            self.disk as u64,
            u64::from(state.shutdown),
            u64::from(self.failed),
            u64::from(self.resting),
            of(self.accepted.as_ref().map(|(key, ..)| key)),
            u64::from(state.hinted),
            u64::from(state.stepping),
            state
                .retry_at
                .map_or(0, |at| 1 + u64::from(at > self.start)),
            u64::from(state.retries),
            u64::from(state.spent.is_some()),
            u64::from(state.declined.is_some()),
            u64::from(state.later.is_some()),
            state.deferred.map_or(0, |pin| pin.index_revision),
            state.head.map_or(0, |pin| pin.index_revision),
            of(state.live.as_ref().map(|live| &live.key)),
            of(state.request.as_ref().map(|request| &request.key)),
            of(self.step.as_ref().map(|live| &live.key)),
            state.published.len() as u64,
        ];
        for published in &state.published {
            print.push(id(&published.key) * 2 + u64::from(published.report_once));
        }
        counts.push(self.accepted.as_ref().map_or(0, |(_, since, _)| *since));
        counts.push(self.accepted.as_ref().map_or(0, |(.., latest)| *latest));
        counts.push(state.live.as_ref().map_or(0, |live| live.read));
        counts.push(state.request.as_ref().map_or(0, |request| request.since));
        let read = state.request.as_ref().and_then(|request| request.read);
        counts.push(read.unwrap_or(0));
        counts.push(state.declined.as_ref().map_or(0, |(turn, _)| *turn));
        counts.push(self.step.as_ref().map_or(0, |live| live.read));
        for call in &self.calls {
            let (kind, key, since, asked) = match call {
                Call::New => (0, 0, 0, 0),
                Call::Began(since) => (1, 0, *since, 0),
                Call::Read(b) => (2, building(b), b.since.unwrap(), 0),
                Call::Waits(b, asked) => (3, building(b), b.since.unwrap(), *asked),
                Call::Rereads(b) => (4, building(b), b.since.unwrap(), 0),
                Call::Done => (5, 0, 0, 0),
            };
            print.extend([kind, key]);
            counts.extend([since, asked]);
        }
        let (kind, key, turn, read) = match &self.owner {
            Owner::Idle => (0, 0, 0, 0),
            Owner::Began(turn) => (1, 0, *turn, 0),
            Owner::Reads(turn, read) => (2, 0, *turn, *read),
            Owner::Read(turn, live) => (3, id(&live.key), *turn, live.read),
            Owner::Builds(turn, key) => (4, id(key), *turn, 0),
            Owner::Judges(turn, key, end) => (5, id(key) * 64 + end.len() as u64, *turn, 0),
        };
        print.extend([kind, key]);
        counts.extend([turn, read]);
        let mut order = counts.clone();
        order.sort_unstable();
        order.dedup();
        print.extend(
            counts
                .iter()
                .map(|count| order.binary_search(count).unwrap() as u64),
        );
        print
    }
}

const LENGTH: usize = 9;

/// Every order of up to `length` moves from `start`.
fn try_all(start: World, length: usize) {
    let mut seen = HashSet::from([start.fingerprint()]);
    let mut queue = VecDeque::from([(start, Vec::<String>::new())]);
    while let Some((world, path)) = queue.pop_front() {
        let before = world.last_read();
        // A failure names the moves that led to it.
        let moves = std::panic::AssertUnwindSafe(|| {
            world.clone().settles();
            let mut moves = world.moves();
            for (_, next) in &mut moves {
                next.check(before.clone());
            }
            moves
        });
        let moves = std::panic::catch_unwind(moves)
            .unwrap_or_else(|_| panic!("after these moves, or one more: {path:#?}"));
        for (name, next) in moves {
            if path.len() < length && seen.insert(next.fingerprint()) {
                let mut path = path.clone();
                path.push(name);
                queue.push_back((next, path));
            }
        }
    }
    println!("{} different states", seen.len());
}

#[test]
fn every_order_of_questions_turns_edits_and_failures_keeps_the_rules() {
    for (heads, catchup) in [
        (HEADS, false),
        (EDITED, false),
        (HEADS, true),
        (EDITED, true),
    ] {
        try_all(World::new(heads, catchup), LENGTH);
    }
    // Also from the last attempt, and from used-up ones: too many moves lead there.
    for heads in [HEADS, EDITED] {
        let mut world = World::new(heads, false);
        let live = world.read();
        world.state.observe(live);
        world.state.retries = CONTENTION_RETRIES;
        world.failed = CONTENTION_RETRIES;
        world.state.hinted = true;
        assert!(contention(&anyhow::anyhow!(BUSY)) && !contention(&anyhow::anyhow!(FAULT)));
        for name in ["a turn begins", "the turn is admitted", "the turn reads"] {
            world.play(name);
        }
        world.play("the turn chooses");
        try_all(world.clone(), LENGTH);
        world.play(&format!("the build fails: {BUSY}"));
        world.play("the build is judged");
        assert!(world.state.spent.is_some());
        try_all(world, LENGTH);
    }
}
