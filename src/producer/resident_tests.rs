//! The resident-server owner (#1420) on an injected clock, with fake processes and directories.
//! Every step is synchronized: `settle` forces a monitor pass at the fake time and waits for it,
//! and a handshake that must be caught mid-way signals the test and waits to be released.

use super::ExitReport;
use super::auto::Clock;
use super::auto_gate::Probes;
use super::exec::{Priority, ProducerSpec};
use super::resident::*;
use super::{GroupStatus, ProcessIdentity};
use crate::batch_descriptor::ResidentFallback;
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const NOW_MS: u64 = 1_800_000_000_000;
const STUB: &str = "stub";
const LIMIT: u64 = 1024 * 1024;
const IDLE: Duration = Duration::from_secs(600);
const TIMEOUT: Duration = Duration::from_secs(60);
const SAMPLE: Duration = Duration::from_secs(1);

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

// --- Fakes ---

struct FakeClock {
    base: Instant,
    offset: Mutex<Duration>,
}

impl FakeClock {
    fn advance(&self, by: Duration) {
        *self.offset.lock().unwrap() += by;
    }

    fn now_ms(&self) -> u64 {
        self.epoch_ms()
    }
}

impl Clock for FakeClock {
    fn instant(&self) -> Instant {
        self.base + *self.offset.lock().unwrap()
    }

    fn epoch_ms(&self) -> u64 {
        NOW_MS + self.offset.lock().unwrap().as_millis() as u64
    }
}

#[derive(Default)]
struct FakeProbes {
    battery: AtomicBool,
}

impl Probes for FakeProbes {
    fn on_battery(&self) -> Option<bool> {
        Some(self.battery.load(Ordering::SeqCst))
    }

    fn load_saturated(&self) -> Option<bool> {
        None
    }
}

/// One fake server's controls, shared with the test.
struct Ctl {
    pgid: i32,
    exited: AtomicBool,
    rss: AtomicU64,
    stopped: AtomicBool,
    exit_code: AtomicI32,
    /// What the stop establishes about the group.
    group: Mutex<GroupStatus>,
    /// When set, a stop reports on the first channel and waits on the second.
    hold: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    /// The test's end of the socket, kept to end the server's output at a stop.
    peer: UnixStream,
}

impl Ctl {
    /// Hold this server's next stop: returns (stop entered, release).
    fn hold_stop(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        *self.hold.lock().unwrap() = Some((entered_tx, release_rx));
        (entered, release)
    }
}

struct FakeProcess {
    ctl: Arc<Ctl>,
    io: Option<ServerIo>,
}

impl ServerProcess for FakeProcess {
    fn identity(&self) -> ProcessIdentity {
        ProcessIdentity {
            pgid: self.ctl.pgid,
            leader_start_time: 1,
        }
    }

    fn take_io(&mut self) -> Option<ServerIo> {
        self.io.take()
    }

    fn exited(&mut self) -> bool {
        self.ctl.exited.load(Ordering::SeqCst)
    }

    fn resident_bytes(&mut self) -> u64 {
        self.ctl.rss.load(Ordering::SeqCst)
    }

    fn stop(self: Box<Self>) -> Stopped {
        if let Some((entered, release)) = self.ctl.hold.lock().unwrap().take() {
            entered.send(()).unwrap();
            let _ = release.recv();
        }
        self.ctl.stopped.store(true, Ordering::SeqCst);
        let _ = self.ctl.peer.shutdown(Shutdown::Both);
        Stopped {
            exit: ExitReport {
                code: Some(self.ctl.exit_code.load(Ordering::SeqCst)),
                ..ExitReport::default()
            },
            group_status: *self.ctl.group.lock().unwrap(),
            stderr_tail: "first\n\nlast\n".to_owned(),
        }
    }
}

#[derive(Default)]
struct FakeSpawner {
    servers: Mutex<Vec<Arc<Ctl>>>,
    /// Answer `ping` with `pong`; otherwise the server reads and never answers.
    silent: AtomicBool,
    fail: AtomicBool,
    alive: Mutex<BTreeSet<i32>>,
    /// Every group ID `group_exists` was asked about.
    probed: Mutex<Vec<i32>>,
}

impl FakeSpawner {
    fn count(&self) -> usize {
        self.servers.lock().unwrap().len()
    }

    fn last(&self) -> Arc<Ctl> {
        self.servers.lock().unwrap().last().unwrap().clone()
    }
}

impl Spawner for FakeSpawner {
    fn spawn(&self, spec: &ProducerSpec) -> Result<Box<dyn ServerProcess>> {
        ensure!(!self.fail.load(Ordering::SeqCst), "producer_failed: spawn");
        assert!(spec.cwd.ends_with("worktree"), "{}", spec.cwd.display());
        let (ours, theirs) = UnixStream::pair()?;
        let silent = self.silent.load(Ordering::SeqCst);
        let server = theirs.try_clone()?;
        std::thread::spawn(move || {
            let mut out = server.try_clone().unwrap();
            for line in BufReader::new(server).lines() {
                let Ok(line) = line else { return };
                if !silent && line == "ping" && writeln!(out, "pong").is_err() {
                    return;
                }
            }
        });
        let ctl = Arc::new(Ctl {
            pgid: 4000 + self.count() as i32,
            exited: AtomicBool::new(false),
            rss: AtomicU64::new(10),
            stopped: AtomicBool::new(false),
            exit_code: AtomicI32::new(0),
            group: Mutex::new(GroupStatus::Empty),
            hold: Mutex::new(None),
            peer: theirs,
        });
        self.servers.lock().unwrap().push(ctl.clone());
        let io = ServerIo {
            input: Box::new(ours.try_clone()?),
            output: Box::new(BufReader::new(ours)),
        };
        Ok(Box::new(FakeProcess { ctl, io: Some(io) }))
    }

    fn group_exists(&self, pgid: i32) -> bool {
        self.probed.lock().unwrap().push(pgid);
        self.alive.lock().unwrap().contains(&pgid)
    }
}

struct FakeDirs {
    base: tempfile::TempDir,
    /// When set, the next write of a record in this state reports on the first channel and
    /// waits on the second before it writes.
    hold: Mutex<Option<HeldWrite>>,
}

/// A held record write: the state it waits for, then (entered, release).
type HeldWrite = (String, mpsc::Sender<()>, mpsc::Receiver<()>);

impl FakeDirs {
    /// Hold the next write of a record in `state`: returns (write entered, release).
    fn hold_write(&self, state: &str) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        *self.hold.lock().unwrap() = Some((state.to_owned(), entered_tx, release_rx));
        (entered, release)
    }
}

impl FakeDirs {
    fn dir(&self, producer: &str, id: &str) -> PathBuf {
        self.base.path().join(producer).join(id)
    }
}

impl ServerDirs for FakeDirs {
    fn create(&self, producer: &str, server_id: &str) -> Result<PathBuf> {
        let dir = self.dir(producer, server_id);
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    fn write_record(&self, record: &ServerRecord) -> Result<()> {
        let held = {
            let mut hold = self.hold.lock().unwrap();
            match hold.as_ref() {
                Some((state, _, _)) if *state == record.state => hold.take(),
                _ => None,
            }
        };
        if let Some((_, entered, release)) = held {
            entered.send(()).unwrap();
            let _ = release.recv();
        }
        let dir = self.dir(&record.producer, &record.server_id);
        fs::write(dir.join("server.json"), serde_json::to_vec(record)?)?;
        Ok(())
    }

    fn remove(&self, producer: &str, server_id: &str) -> Result<()> {
        let _ = fs::remove_dir_all(self.dir(producer, server_id));
        Ok(())
    }

    fn leftovers(&self) -> Result<Vec<Leftover>> {
        let mut found = Vec::new();
        for producer in fs::read_dir(self.base.path())? {
            let producer = producer?;
            for server in fs::read_dir(producer.path())? {
                let server = server?;
                let record = match fs::read(server.path().join("server.json")) {
                    Ok(bytes) => ResidentRecord::Present(bytes),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        ResidentRecord::Absent
                    }
                    Err(_) => ResidentRecord::Unreadable,
                };
                found.push((
                    producer.file_name().into_string().unwrap(),
                    server.file_name().into_string().unwrap(),
                    record,
                ));
            }
        }
        Ok(found)
    }
}

// --- Harness ---

struct H {
    owner: ResidentOwner,
    clock: Arc<FakeClock>,
    spawner: Arc<FakeSpawner>,
    dirs: Arc<FakeDirs>,
    probes: Arc<FakeProbes>,
}

fn allowed() -> Retained {
    Retained::Allowed {
        idle: IDLE,
        battery_gate: true,
        load_gate: true,
    }
}

fn policy(retained: Retained) -> ResidentPolicy {
    ResidentPolicy {
        fallback: Retained::Off,
        producers: BTreeMap::from([(STUB.to_owned(), retained)]),
    }
}

impl H {
    fn new() -> Self {
        Self::with_dirs(tempfile::tempdir().unwrap(), Arc::default())
    }

    fn with_dirs(base: tempfile::TempDir, spawner: Arc<FakeSpawner>) -> Self {
        let h = Self {
            owner: ResidentOwner::default(),
            clock: Arc::new(FakeClock {
                base: Instant::now(),
                offset: Mutex::new(Duration::ZERO),
            }),
            spawner,
            dirs: Arc::new(FakeDirs {
                base,
                hold: Mutex::new(None),
            }),
            probes: Arc::default(),
        };
        h.owner.start(super::resident::Deps {
            clock: h.clock.clone(),
            probes: h.probes.clone(),
            spawner: h.spawner.clone(),
            dirs: h.dirs.clone(),
            sample: SAMPLE,
        });
        h.owner.retain(policy(allowed()));
        h
    }

    fn acquire(&self, key: &str) -> Result<ResidentLease, Refusal> {
        self.owner
            .acquire_server(request(key), &AtomicBool::new(false))
    }

    /// Acquire, use once and return the server ready.
    fn warm(&self, key: &str) -> String {
        let mut lease = self.acquire(key).unwrap();
        ping(lease.io()).unwrap();
        let id = lease.server_id().to_owned();
        lease.complete();
        id
    }

    fn advance(&self, by: Duration) {
        self.clock.advance(by);
        self.owner.settle();
    }

    fn status(&self) -> Value {
        self.owner.status(STUB)
    }
}

fn spec(dir: &Path) -> ProducerSpec {
    let worktree = dir.join("worktree");
    fs::create_dir_all(&worktree).unwrap();
    ProducerSpec {
        argv: vec!["stub".into()],
        cwd: worktree,
        env: BTreeMap::new(),
        artifact: dir.join("out"),
        log_dir: None,
        priority: Priority::Low,
    }
}

fn ping(io: &mut ServerIo) -> Result<()> {
    writeln!(io.input, "ping")?;
    io.input.flush()?;
    let mut line = String::new();
    io.output.read_line(&mut line)?;
    ensure!(line.trim() == "pong", "handshake answered {line:?}");
    Ok(())
}

fn request(key: &str) -> AcquireRequest {
    AcquireRequest {
        producer: STUB.to_owned(),
        key: key.to_owned(),
        memory_bytes: LIMIT,
        timeout: TIMEOUT,
        prepare: Box::new(|dir| Ok(spec(dir))),
        handshake: Box::new(ping),
        build_data: None,
        start: true,
        nested: None,
    }
}

/// A request whose handshake reports that it started and then waits for the test.
fn held_request(key: &str) -> (AcquireRequest, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel::<()>();
    let mut request = request(key);
    request.handshake = Box::new(move |io| {
        entered_tx.send(()).unwrap();
        let _ = release_rx.recv();
        ping(io)
    });
    (request, entered, release)
}

// --- Tests ---

#[test]
fn backoff_doubles_from_ten_seconds_and_caps_at_thirty_minutes() {
    assert_eq!(backoff(1), secs(10));
    assert_eq!(backoff(2), secs(20));
    assert_eq!(backoff(8), secs(1280));
    assert_eq!(backoff(9), secs(1800));
    assert_eq!(backoff(u32::MAX), secs(1800));
}

#[test]
fn server_key_covers_template_trust_argv_and_env() {
    let env = BTreeMap::from([("HOME".to_owned(), "/h".to_owned())]);
    let key = server_key("t", "restricted", &["a".into()], &env);
    assert_eq!(key.len(), 64);
    assert_eq!(key, server_key("t", "restricted", &["a".into()], &env));
    assert_ne!(key, server_key("u", "restricted", &["a".into()], &env));
    assert_ne!(key, server_key("t", "trusted", &["a".into()], &env));
    assert_ne!(key, server_key("t", "restricted", &["b".into()], &env));
    assert_ne!(
        key,
        server_key("t", "restricted", &["a".into()], &BTreeMap::new())
    );
}

#[test]
fn starts_on_first_acquire_and_reuses_the_ready_server() {
    let h = H::new();
    assert_eq!(h.status()["state"], "stopped");
    assert_eq!(h.spawner.count(), 0, "nothing starts before an acquisition");

    let mut lease = h.acquire("k").unwrap();
    let status = h.status();
    assert_eq!(status["state"], "busy");
    assert_eq!(status["enabled"], true);
    assert_eq!(status["serverId"], lease.server_id());
    assert_eq!(status["processId"], 4000);
    assert_eq!(status["startedAt"], NOW_MS);
    assert_eq!(status["memoryLimitBytes"], LIMIT);
    assert_eq!(status["idleStopAt"], Value::Null);
    let record: ServerRecord = serde_json::from_slice(
        &fs::read(h.dirs.dir(STUB, lease.server_id()).join("server.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(record.state, "running");
    assert_eq!(record.key, "k");
    ping(lease.io()).unwrap();
    let first = lease.server_id().to_owned();
    lease.complete();

    h.clock.advance(secs(5));
    let status = h.status();
    assert_eq!(status["state"], "ready");
    assert_eq!(status["lastUsedAt"], NOW_MS);
    assert_eq!(status["idleStopAt"], NOW_MS + IDLE.as_millis() as u64);
    assert_eq!(h.warm("k"), first, "the same key reuses the server");
    assert_eq!(h.spawner.count(), 1);
    assert_eq!(h.status()["lastUsedAt"], NOW_MS + 5000);
}

#[test]
fn idle_shutdown_is_not_a_failure() {
    let h = H::new();
    let id = h.warm("k");
    h.advance(IDLE - secs(1));
    assert_eq!(h.status()["state"], "ready");
    assert!(!h.spawner.last().stopped.load(Ordering::SeqCst));

    h.advance(secs(1));
    let status = h.status();
    assert_eq!(status["state"], "stopped");
    assert_eq!(status["reason"], "idle");
    assert_eq!(status["consecutiveFailures"], 0);
    assert_eq!(status["nextStartAt"], Value::Null);
    assert_eq!(status["lastExit"]["reason"], "idle");
    assert_eq!(status["lastExit"]["groupStatus"], "empty");
    assert!(h.spawner.last().stopped.load(Ordering::SeqCst));
    assert!(
        !h.dirs.dir(STUB, &id).exists(),
        "a stopped server's directory goes"
    );

    // No back-off: the next acquisition starts a new server at once.
    assert_ne!(h.warm("k"), id);
    assert_eq!(h.spawner.count(), 2);
}

/// The stop reason names the bound and the option that raises it (#1840).
const OVER_LIMIT: &str =
    "limit_exceeded: producer memory over 1 MiB; raise it with --memory-mib on a manual run";

/// #1840: a use learns that its server was stopped for its memory, at once and after the stop.
#[test]
fn a_lease_knows_its_server_was_over_its_memory_bound() {
    let h = H::new();
    let lease = h.acquire("k").unwrap();
    assert_eq!(lease.breach(), None);
    h.spawner.last().rss.store(LIMIT + 1, Ordering::SeqCst);
    h.advance(SAMPLE);
    assert_eq!(lease.breach(), Some(OVER_LIMIT));
    lease.fail("resident: failed (end of output)");
    h.owner.settle();
    assert_eq!(h.status()["reason"], OVER_LIMIT);

    h.advance(secs(10));
    let next = h.acquire("k").unwrap();
    assert_eq!(next.breach(), None, "a new server starts clean");
}

/// #1840: a server stopped at its memory bound while it starts is why its run got none, also
/// when the start's deadline passes before the stop is done.
#[test]
fn a_memory_breach_during_a_start_is_its_reason_past_the_deadline_too() {
    for expires in [false, true] {
        let h = Arc::new(H::new());
        let (request, entered, _release) = held_request("k");
        let waiter = {
            let h = h.clone();
            std::thread::spawn(move || {
                h.owner
                    .acquire_server(request, &AtomicBool::new(false))
                    .err()
            })
        };
        entered.recv().unwrap();
        let server = h.spawner.last();
        let (stopping, release_stop) = server.hold_stop();
        server.rss.store(LIMIT + 1, Ordering::SeqCst);
        h.clock.advance(SAMPLE);
        h.owner.nudge();
        stopping.recv().unwrap();
        if expires {
            h.clock.advance(TIMEOUT);
            h.owner.nudge();
        } else {
            release_stop.send(()).unwrap();
        }
        let refusal = waiter.join().unwrap().unwrap();
        assert_eq!(refusal, Refusal::StartFailed(OVER_LIMIT.to_owned()));
        assert_eq!(refusal.fallback(), ResidentFallback::MemoryLimit);
        drop(release_stop);
        h.owner.settle();
    }
}

/// #1840: a run that waits for a start a superseded run began learns why it failed. One that
/// comes while that server is already being stopped finds an earlier run's failure: the
/// back-off.
#[test]
fn a_run_waiting_for_an_inherited_start_learns_of_its_memory_breach() {
    for waits_for_the_start in [true, false] {
        let h = Arc::new(H::new());
        let (request, entered, _release) = held_request("k");
        let cancel = Arc::new(AtomicBool::new(false));
        let first = {
            let (h, cancel) = (h.clone(), cancel.clone());
            std::thread::spawn(move || h.owner.acquire_server(request, &cancel).err())
        };
        entered.recv().unwrap();
        cancel.store(true, Ordering::SeqCst);
        assert_eq!(first.join().unwrap(), Some(Refusal::Cancelled));

        let next = || {
            h.owner.once_waiting(|| {
                let h = h.clone();
                std::thread::spawn(move || h.acquire("k").err())
            })
        };
        let server = h.spawner.last();
        let (stopping, release_stop) = server.hold_stop();
        let early = waits_for_the_start.then(next);
        server.rss.store(LIMIT + 1, Ordering::SeqCst);
        h.clock.advance(SAMPLE);
        h.owner.nudge();
        stopping.recv().unwrap();
        let waiting = early.unwrap_or_else(next);
        release_stop.send(()).unwrap();
        let refusal = waiting.join().unwrap().unwrap();
        if waits_for_the_start {
            assert_eq!(refusal, Refusal::StartFailed(OVER_LIMIT.to_owned()));
        } else {
            assert!(matches!(refusal, Refusal::Backoff { .. }), "{refusal:?}");
        }
        h.owner.settle();
        let later = h.acquire("k").err().unwrap();
        assert!(matches!(later, Refusal::Backoff { .. }), "{later:?}");
    }
}

/// #1840: a run that comes while the server an earlier run used is being stopped at its bound
/// finds the back-off, not that run's cause.
#[test]
fn a_run_after_a_failed_use_finds_the_back_off() {
    let h = Arc::new(H::new());
    h.warm("k");
    let lease = h.acquire("k").unwrap();
    let server = h.spawner.last();
    let (stopping, release_stop) = server.hold_stop();
    server.rss.store(LIMIT + 1, Ordering::SeqCst);
    h.clock.advance(SAMPLE);
    h.owner.nudge();
    stopping.recv().unwrap();
    assert_eq!(lease.breach(), Some(OVER_LIMIT));
    drop(lease);
    let next = h.owner.once_waiting(|| {
        let h = h.clone();
        std::thread::spawn(move || h.acquire("k").err())
    });
    release_stop.send(()).unwrap();
    let refusal = next.join().unwrap().unwrap();
    assert!(matches!(refusal, Refusal::Backoff { .. }), "{refusal:?}");
}

/// #1840: a run still reads its server's directory after the server was stopped, so the
/// directory stays until the lease ends.
#[test]
fn a_stopped_servers_directory_stays_until_its_lease_ends() {
    let h = H::new();
    let id = h.warm("k");
    let lease = h.acquire("k").unwrap();
    h.spawner.last().rss.store(LIMIT + 1, Ordering::SeqCst);
    h.advance(SAMPLE);
    assert_eq!(h.status()["state"], "backoff");
    assert_eq!(lease.breach(), Some(OVER_LIMIT));
    assert!(h.dirs.dir(STUB, &id).exists());
    drop(lease);
    assert!(!h.dirs.dir(STUB, &id).exists());
    assert_eq!(h.status()["consecutiveFailures"], 1);
}

/// #1840: the cause a batch run records for each refusal.
#[test]
fn every_refusal_has_its_fallback_cause() {
    for (refusal, cause) in [
        (
            Refusal::StartFailed(OVER_LIMIT.into()),
            ResidentFallback::MemoryLimit,
        ),
        (
            Refusal::StartFailed("start failed: handshake".into()),
            ResidentFallback::StartFailed,
        ),
        (Refusal::NotReady, ResidentFallback::StartFailed),
        (Refusal::Backoff { until_ms: 1 }, ResidentFallback::Backoff),
        (Refusal::Gated("battery"), ResidentFallback::Gated),
        (Refusal::Busy, ResidentFallback::Unavailable),
        (Refusal::Closed, ResidentFallback::Unavailable),
    ] {
        assert_eq!(refusal.fallback(), cause, "{refusal:?}");
    }
}

#[test]
fn a_memory_breach_stops_the_server_and_backs_off() {
    let h = H::new();
    h.warm("k");
    h.advance(SAMPLE);
    assert_eq!(h.status()["rssBytes"], 10);

    h.spawner.last().rss.store(LIMIT + 1, Ordering::SeqCst);
    h.advance(SAMPLE);
    let status = h.status();
    assert_eq!(status["state"], "backoff");
    assert_eq!(status["reason"], OVER_LIMIT);
    assert_eq!(status["consecutiveFailures"], 1);
    let until = h.clock.now_ms() + 10_000;
    assert_eq!(status["nextStartAt"], until);
    assert_eq!(
        status["lastExit"]["stderrLines"],
        serde_json::json!(["first", "last"])
    );
    assert!(h.spawner.last().stopped.load(Ordering::SeqCst));
    assert!(matches!(
        h.acquire("k"),
        Err(Refusal::Backoff { until_ms }) if until_ms == until
    ));
    assert_eq!(h.spawner.count(), 1, "no restart during the back-off");
}

#[test]
fn a_crash_backs_off_doubling_and_a_completed_use_resets_it() {
    let h = H::new();
    h.warm("k");
    let crashed = h.spawner.last();
    crashed.exit_code.store(1, Ordering::SeqCst);
    crashed.exited.store(true, Ordering::SeqCst);
    h.owner.settle();
    let status = h.status();
    assert_eq!(status["state"], "backoff");
    assert_eq!(status["reason"], "exited: code 1");
    assert_eq!(status["lastExit"]["exit"], "code 1");
    assert_eq!(status["consecutiveFailures"], 1);
    assert!(matches!(h.acquire("k"), Err(Refusal::Backoff { .. })));

    // After 10 s it restarts lazily; a start that fails doubles the back-off.
    h.advance(secs(10));
    assert_eq!(h.status()["state"], "stopped", "the back-off is over");
    h.spawner.fail.store(true, Ordering::SeqCst);
    assert_eq!(
        h.acquire("k").err(),
        Some(Refusal::StartFailed(
            "start failed: producer_failed".to_owned()
        ))
    );
    let status = h.status();
    assert_eq!(status["consecutiveFailures"], 2);
    assert_eq!(status["nextStartAt"], h.clock.now_ms() + 20_000);

    h.advance(secs(20));
    h.spawner.fail.store(false, Ordering::SeqCst);
    h.warm("k");
    let status = h.status();
    assert_eq!(status["consecutiveFailures"], 0);
    assert_eq!(status["nextStartAt"], Value::Null);
    assert_eq!(h.spawner.count(), 2);
}

#[test]
fn a_new_key_replaces_the_server_without_a_failure() {
    let h = H::new();
    let first = h.warm("k1");
    let old = h.spawner.last();
    let second = h.warm("k2");
    assert_ne!(first, second);
    assert!(old.stopped.load(Ordering::SeqCst));
    assert_eq!(h.spawner.count(), 2);
    let status = h.status();
    assert_eq!(status["state"], "ready");
    assert_eq!(status["consecutiveFailures"], 0);
    assert_eq!(status["lastExit"]["reason"], "stopped: superseded server");
}

#[test]
fn retain_stops_servers_it_no_longer_allows_and_reports_why() {
    let h = H::new();
    h.warm("k");
    h.owner.retain(policy(Retained::Off));
    h.owner.settle();
    assert!(h.spawner.last().stopped.load(Ordering::SeqCst));
    let status = h.status();
    assert_eq!(status["state"], "off");
    assert_eq!(status["enabled"], false);
    assert_eq!(status["lastExit"]["reason"], "stopped: not retained");
    assert_eq!(status["consecutiveFailures"], 0);
    assert_eq!(
        h.acquire("k").err(),
        Some(Refusal::NotRetained("off".to_owned()))
    );

    h.owner
        .retain(policy(Retained::NeedsApproval("no approval record".into())));
    let status = h.status();
    assert_eq!(status["state"], "needsApproval");
    assert_eq!(status["enabled"], true);
    assert_eq!(status["reason"], "no approval record");
    assert_eq!(
        h.acquire("k").err(),
        Some(Refusal::NotRetained("needsApproval".to_owned()))
    );

    h.owner.retain(ResidentPolicy {
        fallback: Retained::InvalidConfig("producers.toml syntax error".into()),
        producers: BTreeMap::new(),
    });
    let status = h.status();
    assert_eq!(status["state"], "invalidConfig");
    assert_eq!(status["reason"], "producers.toml syntax error");
    assert_eq!(h.spawner.count(), 1);
}

#[test]
fn a_dropped_lease_stops_the_server_but_a_failed_one_counts() {
    let h = H::new();
    drop(h.acquire("k").unwrap());
    h.owner.settle();
    let status = h.status();
    assert_eq!(status["state"], "stopped");
    assert_eq!(status["reason"], "stopped: use cancelled");
    assert_eq!(status["consecutiveFailures"], 0);

    h.acquire("k").unwrap().fail("protocol error");
    h.owner.settle();
    let status = h.status();
    assert_eq!(status["state"], "backoff");
    assert_eq!(status["reason"], "protocol error");
    assert_eq!(status["consecutiveFailures"], 1);
}

/// A run that fails on its own state discards the server (#1417): it is stopped, and that stop
/// is not a failure.
#[test]
fn a_discarded_lease_stops_the_server_without_a_failure() {
    let h = H::new();
    h.acquire("k")
        .unwrap()
        .discard("stopped: run failed (stale_basis)");
    h.owner.settle();
    let status = h.status();
    assert_eq!(status["state"], "stopped");
    assert_eq!(status["reason"], "stopped: run failed (stale_basis)");
    assert_eq!(status["consecutiveFailures"], 0);
}

/// A restart (#1419: an inputs change) discards the lease and acquires at once: the
/// acquisition waits for the stop the monitor has not carried out yet, and starts a new server,
/// rather than refusing as busy.
#[test]
fn an_acquisition_right_after_a_discard_waits_for_the_stop_and_starts_anew() {
    let h = H::new();
    let lease = h.acquire("k").unwrap();
    let first = lease.server_id().to_owned();
    lease.discard("stopped: inputs changed");
    let lease = h.acquire("k").expect("a new server, not busy");
    assert_ne!(lease.server_id(), first);
    assert_eq!(h.spawner.count(), 2);
    lease.complete();
    assert_eq!(h.status()["consecutiveFailures"], 0);
}

#[test]
fn a_warm_up_outlives_the_cancelled_acquisition_that_started_it() {
    let h = Arc::new(H::new());
    let (request, entered, release) = held_request("k");
    let cancel = Arc::new(AtomicBool::new(false));
    let waiter = {
        let (h, cancel) = (h.clone(), cancel.clone());
        std::thread::spawn(move || h.owner.acquire_server(request, &cancel).err())
    };
    entered.recv().unwrap();
    assert_eq!(h.status()["state"], "starting");
    // The run is superseded: its acquisition ends, the server keeps warming up.
    cancel.store(true, Ordering::SeqCst);
    assert_eq!(waiter.join().unwrap(), Some(Refusal::Cancelled));
    assert_eq!(h.status()["state"], "starting");
    assert!(!h.spawner.last().stopped.load(Ordering::SeqCst));

    // The next run finds the warm-up and gets the server once it is ready.
    let next = {
        let h = h.clone();
        std::thread::spawn(move || h.acquire("k"))
    };
    release.send(()).unwrap();
    let mut lease = next.join().unwrap().unwrap();
    ping(lease.io()).unwrap();
    assert_eq!(h.status()["serverId"], lease.server_id());
    lease.complete();
    assert_eq!(h.spawner.count(), 1);
    assert_eq!(h.status()["state"], "ready");
}

#[test]
fn a_handshake_past_the_run_timeout_is_a_failed_start() {
    let h = Arc::new(H::new());
    h.spawner.silent.store(true, Ordering::SeqCst);
    let (entered_tx, entered) = mpsc::channel();
    let mut request = request("k");
    request.handshake = Box::new(move |io| {
        entered_tx.send(()).unwrap();
        ping(io)
    });
    let waiter = {
        let h = h.clone();
        std::thread::spawn(move || {
            h.owner
                .acquire_server(request, &AtomicBool::new(false))
                .err()
        })
    };
    entered.recv().unwrap();
    h.advance(TIMEOUT - secs(1));
    assert_eq!(h.status()["state"], "starting");
    h.advance(secs(1));
    assert_eq!(
        waiter.join().unwrap(),
        Some(Refusal::StartFailed("start failed: timed_out".to_owned()))
    );
    let status = h.status();
    assert_eq!(status["state"], "backoff");
    assert_eq!(status["consecutiveFailures"], 1);
    assert!(h.spawner.last().stopped.load(Ordering::SeqCst));
}

#[test]
fn a_use_past_the_run_timeout_stops_the_server_as_a_failure() {
    let h = H::new();
    let lease = h.acquire("k").unwrap();
    h.advance(TIMEOUT);
    let status = h.status();
    assert_eq!(status["state"], "backoff");
    assert_eq!(status["reason"], "timed_out");
    // The late lease finds its server gone and changes nothing.
    lease.complete();
    assert_eq!(h.status()["state"], "backoff");
    assert_eq!(h.status()["consecutiveFailures"], 1);
}

#[test]
fn a_gate_holds_a_start_back_but_not_a_running_server() {
    let h = H::new();
    h.probes.battery.store(true, Ordering::SeqCst);
    assert_eq!(
        h.acquire("k").err(),
        Some(Refusal::Gated("deferred: battery"))
    );
    assert_eq!(h.spawner.count(), 0);
    h.owner.retain(policy(Retained::Allowed {
        idle: IDLE,
        battery_gate: false,
        load_gate: true,
    }));
    h.warm("k");
    h.owner.retain(policy(allowed()));
    // A running server is not gated.
    h.warm("k");
    assert_eq!(h.spawner.count(), 1);
}

#[test]
fn shutdown_stops_every_server_and_ends_the_monitor() {
    let h = H::new();
    h.warm("k");
    h.owner.shutdown();
    h.owner.settle();
    assert!(h.owner.monitor_done());
    assert!(h.spawner.last().stopped.load(Ordering::SeqCst));
    assert_eq!(h.status()["lastExit"]["reason"], "stopped: runtime closing");
    assert_eq!(h.acquire("k").err(), Some(Refusal::Closed));
}

/// Without a monitor the runtime goes on and its runs use the batch command, so the refusal is
/// a failed start, not a closing owner (#2001). A cancelled run uses no batch command: it is
/// refused as cancelled, which records no note.
#[test]
fn an_owner_without_a_monitor_refuses_as_a_failed_start() {
    let h = H::new();
    h.owner.lose_monitor();
    let refusal = h.acquire("k").err().unwrap();
    assert_eq!(refusal.code(), "resident: start failed (monitor)");
    assert_eq!(refusal.fallback(), ResidentFallback::StartFailed);

    let cancelled = AtomicBool::new(true);
    assert_eq!(
        h.owner.acquire_server(request("k"), &cancelled).err(),
        Some(Refusal::Cancelled)
    );
}

#[test]
fn activation_sweeps_leftovers_without_signalling() {
    let base = tempfile::tempdir().unwrap();
    let record = |id: &str, state: &str, pgid: Option<i32>| ServerRecord {
        server_id: id.to_owned(),
        producer: STUB.to_owned(),
        key: "k".to_owned(),
        process: pgid.map(|pgid| ProcessIdentity {
            pgid,
            leader_start_time: 1,
        }),
        started_at: NOW_MS,
        state: state.to_owned(),
    };
    let write = |id: &str, bytes: Option<Vec<u8>>| {
        let dir = base.path().join(STUB).join(id);
        fs::create_dir_all(dir.join("worktree")).unwrap();
        if let Some(bytes) = bytes {
            fs::write(dir.join("server.json"), bytes).unwrap();
        }
    };
    let json = |record: ServerRecord| Some(serde_json::to_vec(&record).unwrap());
    let id = |c: char| c.to_string().repeat(32);
    let (live, gone, bare) = (id('a'), id('b'), id('c'));
    let (preparing, spawning, malformed, unreadable, foreign) =
        (id('d'), id('e'), id('f'), id('0'), id('1'));
    write(&live, json(record(&live, "running", Some(77))));
    write(&gone, json(record(&gone, "running", Some(78))));
    write(&bare, None);
    write(&preparing, json(record(&preparing, "preparing", None)));
    write(&spawning, json(record(&spawning, "spawning", None)));
    write(&malformed, Some(b"{not json".to_vec()));
    // Another server's record in this directory proves nothing about this one.
    write(&foreign, json(record(&live, "running", Some(78))));
    write(&unreadable, None);
    fs::create_dir(base.path().join(STUB).join(&unreadable).join("server.json")).unwrap();
    let spawner = Arc::new(FakeSpawner::default());
    spawner.alive.lock().unwrap().insert(77);
    let h = H::with_dirs(base, spawner);

    let kept: ServerRecord =
        serde_json::from_slice(&fs::read(h.dirs.dir(STUB, &live).join("server.json")).unwrap())
            .unwrap();
    assert_eq!(kept.state, "abandoned");
    // Removed only with proof: the group is gone, nothing was recorded, or nothing was spawned.
    assert!(!h.dirs.dir(STUB, &gone).exists());
    assert!(!h.dirs.dir(STUB, &bare).exists());
    assert!(!h.dirs.dir(STUB, &preparing).exists());
    // Kept, record and worktree, when nothing can be proven.
    for kept in [&spawning, &malformed, &unreadable, &foreign] {
        let dir = h.dirs.dir(STUB, kept);
        assert!(dir.join("server.json").exists(), "{kept}");
        assert!(dir.join("worktree").exists(), "{kept}");
    }
    assert_eq!(
        fs::read(h.dirs.dir(STUB, &malformed).join("server.json")).unwrap(),
        b"{not json"
    );
    let spawning: ServerRecord =
        serde_json::from_slice(&fs::read(h.dirs.dir(STUB, &spawning).join("server.json")).unwrap())
            .unwrap();
    assert_eq!(spawning.state, "spawning");
    assert_eq!(h.spawner.count(), 0);
}

#[test]
fn a_failed_prepare_is_a_failed_start_and_leaves_no_directory() {
    let h = H::new();
    let mut request = request("k");
    request.prepare = Box::new(|_| anyhow::bail!("producer_unavailable: no node"));
    assert_eq!(
        h.owner
            .acquire_server(request, &AtomicBool::new(false))
            .err(),
        Some(Refusal::StartFailed(
            "start failed: producer_unavailable".to_owned()
        ))
    );
    assert_eq!(h.status()["consecutiveFailures"], 1);
    assert_eq!(
        fs::read_dir(h.dirs.base.path().join(STUB)).unwrap().count(),
        0
    );
}

/// A prepare that fails on the acquiring run's own state (a moved head, a busy store) started
/// nothing: the acquisition refuses with the run's typed line, and no failure or back-off is
/// charged (#1417 review).
#[test]
fn a_run_state_failure_in_prepare_counts_no_failure() {
    let h = H::new();
    let mut request = request("k");
    request.prepare = Box::new(|_| {
        Err(anyhow::Error::new(RunStateError(
            "stale_basis: head revision changed".to_owned(),
        )))
    });
    assert_eq!(
        h.owner
            .acquire_server(request, &AtomicBool::new(false))
            .err(),
        Some(Refusal::RunFailed(
            "stale_basis: head revision changed".to_owned()
        ))
    );
    h.owner.settle();
    let status = h.status();
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
    assert_eq!(status["nextStartAt"], Value::Null, "{status}");
    assert_eq!(
        status["lastExit"]["reason"],
        "stopped: run failed (stale_basis)"
    );
    assert_eq!(
        fs::read_dir(h.dirs.base.path().join(STUB)).unwrap().count(),
        0
    );
    // The next acquisition starts at once: there is no back-off.
    assert!(h.acquire("k").is_ok());
}

/// A supersession that lands after a cold prepare checked the head: the worktree sync sees the
/// cancel and fails with its plain `cancelled`. That is the run's cancel, not the server's
/// failure: the acquisition refuses as cancelled, with no failure and no back-off (#1417 review).
#[test]
fn a_cancel_seen_by_a_cold_prepare_counts_no_failure() {
    let h = H::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut request = request("k");
    let raised = cancel.clone();
    request.prepare = Box::new(move |_| {
        // The head check passed; then the run is superseded and the sync stops on its flag.
        raised.store(true, Ordering::SeqCst);
        crate::producer_profiles::check_cancel(&raised)?;
        unreachable!("the sync stops on the raised flag")
    });
    assert_eq!(
        h.owner.acquire_server(request, &cancel).err(),
        Some(Refusal::Cancelled)
    );
    h.owner.settle();
    let status = h.status();
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
    assert_eq!(status["nextStartAt"], Value::Null, "{status}");
    assert_eq!(status["lastExit"]["reason"], "stopped: start cancelled");
    // The next acquisition starts at once: there is no back-off.
    assert!(h.acquire("k").is_ok());
}

// --- Owning transitions (review of #1446) ---

#[test]
fn a_handshake_that_succeeds_after_the_deadline_never_makes_the_server_ready() {
    let h = Arc::new(H::new());
    let (request, entered, release) = held_request("k");
    let waiter = {
        let h = h.clone();
        std::thread::spawn(move || {
            h.owner
                .acquire_server(request, &AtomicBool::new(false))
                .err()
        })
    };
    entered.recv().unwrap();
    // The deadline passes, and the handshake succeeds before any monitor pass samples it.
    h.clock.advance(TIMEOUT);
    release.send(()).unwrap();
    assert_eq!(
        waiter.join().unwrap(),
        Some(Refusal::StartFailed("start failed: timed_out".to_owned()))
    );
    assert_ne!(h.status()["state"], "ready");
    h.owner.settle();
    let status = h.status();
    assert_eq!(status["state"], "backoff");
    assert_eq!(status["reason"], "start failed: timed_out");
    assert_eq!(status["consecutiveFailures"], 1);
    assert!(h.spawner.last().stopped.load(Ordering::SeqCst));
}

#[test]
fn a_use_completed_after_its_deadline_does_not_return_the_server_ready() {
    let h = H::new();
    let mut lease = h.acquire("k").unwrap();
    ping(lease.io()).unwrap();
    // No monitor pass between the deadline and the completion.
    h.clock.advance(TIMEOUT);
    lease.complete();
    assert_ne!(h.status()["state"], "ready");
    h.owner.settle();
    let status = h.status();
    assert_eq!(status["state"], "backoff");
    assert_eq!(status["reason"], "timed_out");
    assert_eq!(status["consecutiveFailures"], 1);
}

#[test]
fn a_cancelled_acquisition_starts_nothing_and_takes_no_ready_server() {
    let h = H::new();
    let cancelled = AtomicBool::new(true);
    assert_eq!(
        h.owner.acquire_server(request("k"), &cancelled).err(),
        Some(Refusal::Cancelled)
    );
    assert_eq!(h.spawner.count(), 0, "a cancelled run starts no server");
    assert_eq!(fs::read_dir(h.dirs.base.path()).unwrap().count(), 0);

    let id = h.warm("k");
    assert_eq!(
        h.owner.acquire_server(request("k"), &cancelled).err(),
        Some(Refusal::Cancelled)
    );
    let status = h.status();
    assert_eq!(status["state"], "ready", "the server was not lent");
    assert_eq!(status["serverId"], id);
    assert_eq!(h.warm("k"), id);
}

/// A request whose prepare reports that it started and then waits for the test.
fn held_prepare(key: &str) -> (AcquireRequest, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel::<()>();
    let mut request = request(key);
    request.prepare = Box::new(move |dir| {
        entered_tx.send(()).unwrap();
        let _ = release_rx.recv();
        Ok(spec(dir))
    });
    (request, entered, release)
}

#[test]
fn a_prepare_that_crosses_the_deadline_spawns_nothing() {
    let h = Arc::new(H::new());
    let (request, entered, release) = held_prepare("k");
    let waiter = {
        let h = h.clone();
        std::thread::spawn(move || {
            h.owner
                .acquire_server(request, &AtomicBool::new(false))
                .err()
        })
    };
    entered.recv().unwrap();
    h.clock.advance(TIMEOUT);
    release.send(()).unwrap();
    assert_eq!(
        waiter.join().unwrap(),
        Some(Refusal::StartFailed("start failed: timed_out".to_owned()))
    );
    assert_eq!(h.spawner.count(), 0, "nothing was spawned");
    let status = h.status();
    assert_eq!(status["state"], "backoff");
    assert_eq!(status["consecutiveFailures"], 1);
    assert_eq!(
        fs::read_dir(h.dirs.base.path().join(STUB)).unwrap().count(),
        0
    );
}

#[test]
fn a_run_cancelled_while_preparing_spawns_nothing_and_is_not_a_failure() {
    let h = Arc::new(H::new());
    let (request, entered, release) = held_prepare("k");
    let cancel = Arc::new(AtomicBool::new(false));
    let waiter = {
        let (h, cancel) = (h.clone(), cancel.clone());
        std::thread::spawn(move || h.owner.acquire_server(request, &cancel).err())
    };
    entered.recv().unwrap();
    cancel.store(true, Ordering::SeqCst);
    release.send(()).unwrap();
    assert_eq!(waiter.join().unwrap(), Some(Refusal::Cancelled));
    assert_eq!(h.spawner.count(), 0);
    let status = h.status();
    assert_eq!(status["state"], "stopped");
    assert_eq!(status["consecutiveFailures"], 0);
}

// --- Shutdown waits for cleanup (review of #1446) ---

#[test]
fn shutdown_waits_for_every_stop_and_its_cleanup() {
    let h = Arc::new(H::new());
    let id = h.warm("k");
    let ctl = h.spawner.last();
    let (stopping, release) = ctl.hold_stop();
    let (done_tx, done) = mpsc::channel();
    let shutdown = {
        let h = h.clone();
        std::thread::spawn(move || {
            h.owner.shutdown();
            done_tx.send(()).unwrap();
        })
    };
    stopping.recv().unwrap();
    // The monitor is inside the stop: shutdown has not returned and nothing is cleaned up.
    assert!(done.try_recv().is_err());
    assert!(h.dirs.dir(STUB, &id).join("server.json").exists());
    assert!(!h.owner.monitor_done());
    release.send(()).unwrap();
    shutdown.join().unwrap();
    // Once shutdown returns, the group is stopped, the record settled and the monitor gone.
    assert!(ctl.stopped.load(Ordering::SeqCst));
    assert!(!h.dirs.dir(STUB, &id).exists());
    assert_eq!(h.status()["lastExit"]["reason"], "stopped: runtime closing");
    assert!(h.owner.monitor_done());
}

/// The daemon's path: a retired runtime is asked to stop under the registry lock, and the
/// daemon waits on its drain before it exits.
#[test]
fn a_drain_waits_for_a_shutdown_requested_earlier() {
    let h = H::new();
    let id = h.warm("k");
    let ctl = h.spawner.last();
    let (stopping, release) = ctl.hold_stop();
    let drain = h.owner.drain().unwrap();
    h.owner.request_shutdown();
    stopping.recv().unwrap();
    assert!(!drain.done(), "request_shutdown does not wait");
    let waiter = {
        let drain = drain.clone();
        std::thread::spawn(move || drain.wait())
    };
    assert!(!waiter.is_finished());
    release.send(()).unwrap();
    waiter.join().unwrap();
    assert!(drain.done());
    assert!(ctl.stopped.load(Ordering::SeqCst));
    assert!(!h.dirs.dir(STUB, &id).exists());
}

#[test]
fn dropping_the_owner_stops_its_servers_and_ends_its_monitor() {
    let h = H::new();
    h.warm("k");
    let ctl = h.spawner.last();
    let drain = h.owner.drain().unwrap();
    drop(h);
    drain.wait();
    assert!(ctl.stopped.load(Ordering::SeqCst));
}

// --- A leftover's identity is kept (review of #1446) ---

#[test]
fn a_group_not_proven_empty_keeps_its_record_for_the_sweep() {
    for group in [GroupStatus::Survived, GroupStatus::Unknown] {
        let h = H::new();
        let id = h.warm("k");
        let ctl = h.spawner.last();
        *ctl.group.lock().unwrap() = group;
        h.owner.retain(policy(Retained::Off));
        h.owner.settle();
        assert!(ctl.stopped.load(Ordering::SeqCst));
        let record: ServerRecord =
            serde_json::from_slice(&fs::read(h.dirs.dir(STUB, &id).join("server.json")).unwrap())
                .unwrap();
        assert_eq!(record.process.unwrap().pgid, ctl.pgid, "{group:?}");
        assert!(h.dirs.dir(STUB, &id).join("worktree").exists());
        let status = h.status();
        assert_eq!(status["state"], "off");
        assert_eq!(
            status["lastExit"]["groupStatus"],
            serde_json::to_value(group).unwrap()
        );
    }
}

// --- The policy is rechecked before the spawn (review of #1446) ---

#[test]
fn a_producer_no_longer_retained_while_preparing_is_not_spawned() {
    for revoked in [
        Retained::Off,
        Retained::NeedsApproval("no approval record".into()),
    ] {
        let h = Arc::new(H::new());
        let (request, entered, release) = held_prepare("k");
        let waiter = {
            let h = h.clone();
            std::thread::spawn(move || {
                h.owner
                    .acquire_server(request, &AtomicBool::new(false))
                    .err()
            })
        };
        entered.recv().unwrap();
        h.owner.retain(policy(revoked.clone()));
        // The monitor does not look at a server with no process yet.
        h.owner.settle();
        release.send(()).unwrap();
        let refusal = waiter.join().unwrap();
        assert!(
            matches!(refusal, Some(Refusal::NotRetained(_))),
            "{revoked:?}: {refusal:?}"
        );
        assert_eq!(h.spawner.count(), 0, "{revoked:?}: nothing was spawned");
        let status = h.status();
        assert_eq!(status["consecutiveFailures"], 0);
        assert_eq!(status["lastExit"]["reason"], "stopped: not retained");
        assert_eq!(
            fs::read_dir(h.dirs.base.path().join(STUB)).unwrap().count(),
            0
        );
    }
}

// --- Round 3 (review of #1446) ---

/// The spawn marker's durable write takes time; a revocation or the deadline landing during it
/// still keeps the server from being spawned.
#[test]
fn a_revocation_or_deadline_during_the_spawn_marker_write_spawns_nothing() {
    for revoke in [true, false] {
        let h = Arc::new(H::new());
        let (entered, release) = h.dirs.hold_write("spawning");
        let waiter = {
            let h = h.clone();
            std::thread::spawn(move || {
                h.owner
                    .acquire_server(request("k"), &AtomicBool::new(false))
                    .err()
            })
        };
        entered.recv().unwrap();
        if revoke {
            h.owner.retain(policy(Retained::Off));
        } else {
            h.clock.advance(TIMEOUT);
        }
        release.send(()).unwrap();
        let refusal = waiter.join().unwrap();
        if revoke {
            assert_eq!(refusal, Some(Refusal::NotRetained("off".to_owned())));
            assert_eq!(h.status()["consecutiveFailures"], 0);
        } else {
            assert_eq!(
                refusal,
                Some(Refusal::StartFailed("start failed: timed_out".to_owned()))
            );
            assert_eq!(h.status()["consecutiveFailures"], 1);
        }
        assert_eq!(h.spawner.count(), 0, "revoke {revoke}: nothing was spawned");
        assert_eq!(
            fs::read_dir(h.dirs.base.path().join(STUB)).unwrap().count(),
            0
        );
    }
}

/// Records whose state and group do not form one of the exact proving combinations are
/// accidental corruption: kept, never probed and never removed.
#[test]
fn the_sweep_keeps_invalid_state_and_group_combinations_unprobed() {
    let base = tempfile::tempdir().unwrap();
    let write = |id: &str, state: &str, pgid: Option<i32>| {
        let dir = base.path().join(STUB).join(id);
        fs::create_dir_all(dir.join("worktree")).unwrap();
        let record = ServerRecord {
            server_id: id.to_owned(),
            producer: STUB.to_owned(),
            key: "k".to_owned(),
            process: pgid.map(|pgid| ProcessIdentity {
                pgid,
                leader_start_time: 1,
            }),
            started_at: NOW_MS,
            state: state.to_owned(),
        };
        fs::write(
            dir.join("server.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
    };
    let id = |c: char| c.to_string().repeat(32);
    let cases = [
        (id('a'), "preparing", Some(81)),
        (id('b'), "exploded", Some(82)),
        (id('c'), "exploded", None),
        (id('d'), "running", Some(0)),
        (id('e'), "abandoned", Some(-83)),
        (id('f'), "running", None),
        (id('0'), "spawning", Some(84)),
    ];
    for (id, state, pgid) in &cases {
        write(id, state, *pgid);
    }
    // None of these groups is alive: a probe would let the sweep delete them.
    let h = H::with_dirs(base, Arc::default());
    assert_eq!(*h.spawner.probed.lock().unwrap(), Vec::<i32>::new());
    for (id, state, _) in &cases {
        let dir = h.dirs.dir(STUB, id);
        let record: ServerRecord =
            serde_json::from_slice(&fs::read(dir.join("server.json")).unwrap()).unwrap();
        assert_eq!(record.state, *state, "{id}");
        assert!(dir.join("worktree").exists(), "{id}");
    }
}

// --- Unsafe resident levels (review of #1446) ---

/// Activation over a symlinked `resident/` or `resident/<producer>/` refuses the state and
/// leaves what is behind the link untouched: the sweep neither reads nor removes it.
#[test]
fn activation_refuses_symlinked_resident_levels_and_leaves_external_state() {
    use super::state::StateLocation;
    use crate::store::topology::{TopologyRoots, WorkspaceIdentity};
    use std::os::unix::fs::symlink;
    for level in ["resident", "producer"] {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("work");
        fs::create_dir(&workspace).unwrap();
        let roots =
            TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
        let identity = WorkspaceIdentity::discover(Some(&workspace), &workspace).unwrap();
        let location = StateLocation::new(&roots, &identity);
        let state = location.open().unwrap();
        let external = tempfile::tempdir().unwrap();
        let id = "a".repeat(32);
        let server = external.path().join(STUB).join(&id);
        fs::create_dir_all(&server).unwrap();
        fs::write(server.join("sentinel"), "external").unwrap();
        if level == "resident" {
            symlink(external.path(), state.path().join("resident")).unwrap();
        } else {
            fs::create_dir(state.path().join("resident")).unwrap();
            fs::set_permissions(
                state.path().join("resident"),
                std::os::unix::fs::PermissionsExt::from_mode(0o700),
            )
            .unwrap();
            symlink(
                external.path().join(STUB),
                state.path().join("resident").join(STUB),
            )
            .unwrap();
        }
        let owner = ResidentOwner::default();
        owner.start(super::resident::Deps {
            clock: Arc::new(FakeClock {
                base: Instant::now(),
                offset: Mutex::new(Duration::ZERO),
            }),
            probes: Arc::new(FakeProbes::default()),
            spawner: Arc::new(FakeSpawner::default()),
            dirs: Arc::new(super::resident::StateDirs(location)),
            sample: SAMPLE,
        });
        owner.shutdown();
        assert_eq!(
            fs::read_to_string(server.join("sentinel")).unwrap(),
            "external",
            "{level}"
        );
        assert!(!server.join("server.json").exists(), "{level}");
    }
}

/// Nested Cargo workspace sessions (#1636): with two live, a third start asks the least recently
/// used to stop and waits until that stop has finished, so no more than two servers are ever
/// alive. The eviction's stop is held, and nothing new starts meanwhile.
#[test]
fn a_third_nested_session_waits_for_the_evicted_ones_teardown() {
    let h = H::new();
    let session = |root: &str| {
        let mut nested = request("k");
        nested.producer = nested_session(STUB, root);
        nested.nested = Some(NestedAcquire { cap: 2 });
        nested
    };
    let acquire = |root: &str| {
        h.owner
            .acquire_server(session(root), &AtomicBool::new(false))
            .map(ResidentLease::complete)
    };
    acquire("0000000000000001").unwrap();
    let oldest = h.spawner.last();
    h.clock.advance(secs(1));
    acquire("0000000000000002").unwrap();
    assert_eq!(h.spawner.count(), 2);
    let (entered, release) = oldest.hold_stop();
    std::thread::scope(|scope| {
        let third = scope.spawn(|| acquire("0000000000000003"));
        entered.recv().unwrap();
        // The oldest session is stopping, not gone: the third has not started.
        assert_eq!(h.spawner.count(), 2);
        assert!(!oldest.stopped.load(Ordering::SeqCst));
        release.send(()).unwrap();
        third.join().unwrap().unwrap();
    });
    assert!(oldest.stopped.load(Ordering::SeqCst));
    assert_eq!(h.spawner.count(), 3);
    // The third waited for the stop under way and evicted nothing else: the second session is
    // still warm and is lent again without a restart.
    let second = h
        .owner
        .acquire_server(session("0000000000000002"), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(h.spawner.count(), 3);
    second.complete();
}
