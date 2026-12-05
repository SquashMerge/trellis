//! The resident scip-java driver (#1547): `trellis resident-java-driver`, the process a resident
//! scip-java server runs. Trellis spawns it like every resident row (#1420: a new session and
//! group, NDJSON on stdin and stdout, stderr to the server's log), in the checkout itself, as a
//! trusted scip-java run works (#1528). It opens no Trellis state, lock or socket.
//!
//! It keeps a warm Gradle build of the checkout. scip-java's javac plugin writes one SCIP shard
//! per source into a Trellis-owned target root, and rewrites exactly the shards of the sources a
//! compile recompiles; scip-java's Gradle plugin forces every compile to be a full one, which
//! the init script (`drivers/scip-java-resident-init.gradle`) undoes (#1544 §1).
//! - **full**: an emptied target root, `clean scipPrintDependencies scipCompileAll`, then
//!   `scip-java aggregate` of the whole target root. That aggregate is the emission, and the
//!   driver's new base.
//! - **delta**: `scipCompileAll` on the warm build, shards whose source is gone removed, then the
//!   whole target root aggregated again and diffed, document by document, against the base. A
//!   delta re-emits every document whose aggregated bytes differ from the base's and every
//!   document a step since the base changed or added (#1547 dependents rule). A Gradle full
//!   recompilation, an unknown base or an empty delta escalates to a full emission.
//!
//! The module is self-contained: build.rs hashes it with the init script into
//! `TRELLIS_JAVA_DRIVER_SHA256`, the driver's identity in the server key, the ready line, a
//! resident batch's `generation.runtime` and the pin's qualified delta mode. A change to either
//! file needs a new harness record.

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

/// The driver's identity: the SHA-256 of this file and the init script, fixed by build.rs.
pub const DRIVER_SHA256: &str = env!("TRELLIS_JAVA_DRIVER_SHA256");
/// The init script, with `@GRADLE_PLUGIN_JAR@`, `@SCIP_PLUGIN_JAR@` and `@TARGETROOT@`.
pub const INIT_TEMPLATE: &str = include_str!("drivers/scip-java-resident-init.gradle");
/// The hidden subcommand that runs the driver.
pub const SUBCOMMAND: &str = "resident-java-driver";
/// The key of the engine version in the ready line and in `done` replies.
pub const ENGINE_KEY: &str = "scipJava";

const PROTOCOL: u64 = 1;
const MAX_LINE: usize = 1024 * 1024;
/// The launcher's embedded jars, as scip-java's own Gradle mode extracts them.
const EMBEDDED: [&str; 2] = ["gradle-plugin.jar", "scip-plugin.jar"];
/// The largest launcher and embedded jar the driver reads.
const MAX_LAUNCHER_BYTES: u64 = 256 << 20;
const MAX_EMBEDDED_BYTES: u64 = 64 << 20;
/// The most entries one walk of the target root looks at.
const MAX_SHARD_ENTRIES: usize = 1_000_000;
/// How long an interrupted Gradle client gets before it is killed (the run's in-band cancel
/// grace is 2 s).
const INTERRUPT_GRACE: Duration = Duration::from_millis(1200);
/// The most configured excluded tasks, and the longest name (#1547 owner ruling (b)).
pub const MAX_EXCLUDED_TASKS: usize = 16;
pub const MAX_TASK_NAME: usize = 128;

/// Whether `name` is a Gradle task name or path the exclusion list accepts: an optional leading
/// `:`, segments separated by single `:`, no empty segment, no whitespace or control character,
/// none of Gradle's forbidden task-name characters (`/ \ < > " ? * |`), and no leading `-`, so
/// a value can never become an option. At most [`MAX_TASK_NAME`] bytes.
pub fn valid_task_name(name: &str) -> bool {
    let path = name.strip_prefix(':').unwrap_or(name);
    !name.is_empty()
        && name.len() <= MAX_TASK_NAME
        && !name.starts_with('-')
        && path.split(':').all(|segment| {
            !segment.is_empty()
                && !segment.starts_with('.')
                && !segment.ends_with('.')
                && segment.chars().all(|c| {
                    !c.is_whitespace()
                        && !c.is_control()
                        && !matches!(c, '/' | '\\' | '<' | '>' | '"' | '?' | '*' | '|')
                })
        })
}

/// How Trellis starts the driver.
#[derive(Clone, Debug)]
pub struct Config {
    pub driver_sha256: String,
    /// The verified scip-java launcher (a shell-prefixed jar).
    pub launcher: PathBuf,
    /// The build launcher: the checkout's `gradlew`, or the declared `gradle`.
    pub build: PathBuf,
    /// The server's directory: `out/`, `tmp/` and the driver's own `targetroot/` and `gradle/`.
    pub server: PathBuf,
    pub exclude_tasks: Vec<String>,
    /// The approval's memory bound, which the driver holds its Gradle daemons and its own group
    /// to together: the owner's sampling sees only the group (#1547).
    pub memory_bytes: u64,
}

/// Run the driver until its input ends. An error before the ready line fails the server's
/// start; one later fails the use in flight.
pub fn main(config: Config) -> Result<()> {
    ensure!(
        config.driver_sha256 == DRIVER_SHA256,
        "resident-java-driver: driver hash mismatch"
    );
    ensure!(
        config.exclude_tasks.len() <= MAX_EXCLUDED_TASKS
            && config.exclude_tasks.iter().all(|t| valid_task_name(t)),
        "resident-java-driver: invalid excluded task"
    );
    let checkout = std::env::current_dir().context("resident-java-driver: working directory")?;
    // A stop of the server (end of input, or the owner's SIGTERM) stops its Gradle daemons too:
    // they detach into sessions of their own, out of the server's group (#1547).
    let daemons = Daemons::new(config.server.join("gradle/daemon"));
    daemons.watch_signals()?;
    daemons.watch_memory(config.memory_bytes);
    let mut driver = Driver::prepare(config, checkout)?;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    send(
        &mut out,
        &json!({"v": PROTOCOL, "type": "ready", "driverSha256": DRIVER_SHA256,
                ENGINE_KEY: driver.engine}),
    )?;
    let mut input = Input {
        receiver: read_lines(),
        pending: VecDeque::new(),
    };
    let ended = loop {
        let line = match input.next() {
            Ok(Some(line)) => line,
            Ok(None) => break Ok(()),
            Err(error) => break Err(error),
        };
        let reply = driver.handle(&line, &mut input);
        if let Err(error) = send(&mut out, &reply) {
            break Err(error);
        }
    };
    daemons.stop();
    ended
}

// --- The Gradle daemons ---

/// How long an unused Gradle daemon of the server lives on its own: the backstop for a daemon
/// whose driver was killed before it could stop it.
const DAEMON_IDLE_MILLIS: u64 = 15 * 60 * 1000;
/// How often the daemons' and the group's resident set is sampled, as the owner samples a run's.
const SAMPLE: Duration = Duration::from_millis(500);
/// How long a daemon asked to stop gets before it is killed.
const DAEMON_GRACE: Duration = Duration::from_millis(1500);

/// The Gradle daemons this server's builds run on, by PID and start time. Gradle starts a daemon
/// in a session of its own, so the server's group does not hold it: the driver owns it. A daemon
/// is enrolled as soon as it exists, from the server's own registry (`daemon-<pid>.out.log`,
/// which the daemon writes when it starts), by the memory sampler during a build and again by
/// every stop; it is signalled only while its PID still names the process enrolled.
#[derive(Clone)]
struct Daemons(std::sync::Arc<std::sync::Mutex<DaemonState>>);

struct DaemonState {
    registry: PathBuf,
    seen: BTreeSet<String>,
    enrolled: Vec<(i32, u64)>,
}

impl Daemons {
    fn new(registry: PathBuf) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(DaemonState {
            registry,
            seen: BTreeSet::new(),
            enrolled: Vec::new(),
        })))
    }

    /// Enroll every daemon whose log appeared in the registry since the last look.
    fn discover(&self) {
        let Ok(mut state) = self.0.lock() else {
            return;
        };
        let Ok(versions) = fs::read_dir(&state.registry) else {
            return;
        };
        let mut found = Vec::new();
        for version in versions.flatten() {
            let Ok(entries) = fs::read_dir(version.path()) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(pid) = registry_pid(&name) {
                    found.push((
                        format!("{}/{name}", version.file_name().to_string_lossy()),
                        pid,
                    ));
                }
            }
        }
        for (key, pid) in found {
            if state.seen.insert(key)
                && let Some(started) = crate::process_info::start_time(pid)
            {
                state.enrolled.push((pid, started));
            }
        }
    }

    /// The enrolled daemons that are still the processes enrolled.
    fn alive(&self) -> Vec<i32> {
        self.discover();
        let enrolled = self
            .0
            .lock()
            .map(|state| state.enrolled.clone())
            .unwrap_or_default();
        enrolled
            .into_iter()
            .filter(|(pid, started)| crate::process_info::start_time(*pid) == Some(*started))
            .map(|(pid, _)| pid)
            .collect()
    }

    /// SIGTERM every live daemon, then SIGKILL any still there after [`DAEMON_GRACE`].
    fn stop(&self) {
        let signal = |code| {
            for pid in self.alive() {
                // SAFETY: `pid` is a recorded daemon whose start time still matches.
                unsafe {
                    libc::kill(pid, code);
                }
            }
        };
        signal(libc::SIGTERM);
        let deadline = Instant::now() + DAEMON_GRACE;
        while Instant::now() < deadline && !self.alive().is_empty() {
            std::thread::sleep(Duration::from_millis(20));
        }
        signal(libc::SIGKILL);
    }

    /// SIGTERM, SIGHUP and SIGINT (the owner's group stop) stop the daemons, then exit. The
    /// handler only writes the signal to a pipe, whatever thread takes it; a thread of the
    /// driver's reads it and does the rest. Children start with default dispositions (exec
    /// resets handled signals), so a cancel still interrupts a build.
    fn watch_signals(&self) -> Result<()> {
        let mut fds = [0; 2];
        // SAFETY: `fds` has room for both descriptors.
        ensure!(
            unsafe { libc::pipe(fds.as_mut_ptr()) } == 0,
            "resident-java-driver: signal pipe"
        );
        SIGNAL_PIPE.store(fds[1], std::sync::atomic::Ordering::SeqCst);
        for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            // SAFETY: the handler only loads an atomic and calls write(2), which are
            // async-signal-safe.
            let previous =
                unsafe { libc::signal(signal, on_signal as extern "C" fn(libc::c_int) as usize) };
            ensure!(
                previous != libc::SIG_ERR,
                "resident-java-driver: signal handler"
            );
        }
        let daemons = self.clone();
        let read_end = fds[0];
        std::thread::spawn(move || {
            let mut byte = 0_u8;
            loop {
                // SAFETY: one byte into a local buffer from the pipe this thread owns.
                let read = unsafe { libc::read(read_end, (&raw mut byte).cast(), 1) };
                if read == 1 {
                    break;
                }
                if read == 0 {
                    return;
                }
            }
            shutdown(&daemons, 128 + i32::from(byte));
        });
        Ok(())
    }

    /// Hold the daemons and the server's group to `limit` bytes together: checked now, then
    /// every [`SAMPLE`] on a thread of its own. A breach stops the daemons and exits 3.
    fn watch_memory(&self, limit: u64) {
        self.check_memory(limit);
        let daemons = self.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(SAMPLE);
                daemons.check_memory(limit);
            }
        });
    }

    fn check_memory(&self, limit: u64) {
        // SAFETY: getpgrp cannot fail.
        let group = unsafe { libc::getpgrp() };
        let used = crate::process_info::group_resident_bytes(group)
            + self
                .alive()
                .into_iter()
                .filter_map(crate::process_info::resident_bytes)
                .sum::<u64>();
        if used > limit {
            let _ = writeln!(
                std::io::stderr(),
                "resident-java-driver: limit_exceeded: producer memory ({used} bytes with the Gradle daemon)"
            );
            shutdown(self, 3);
        }
    }
}

/// The build or aggregate the driver is running (`pid` 0 for none), and whether the driver is
/// stopping. The PID is set in the critical section that spawns the child and cleared in the one
/// that reaps it, so whoever holds the slot may signal a non-zero PID: that PID is still the
/// driver's unreaped child. A stop holds the slot to the exit, and no child is spawned once it
/// has begun.
struct Slot {
    pid: i32,
    stopping: bool,
}

static CHILD: std::sync::Mutex<Slot> = std::sync::Mutex::new(Slot {
    pid: 0,
    stopping: false,
});

fn child_slot() -> std::sync::MutexGuard<'static, Slot> {
    CHILD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Stop the driver (the owner's signal, or the memory bound): no build starts from here, since
/// the slot is held to the exit; the build in flight is killed; the daemons are stopped (a last
/// registry scan included); then the driver exits with `code`.
fn shutdown(daemons: &Daemons, code: i32) -> ! {
    let mut slot = child_slot();
    slot.stopping = true;
    hold("stopping");
    if slot.pid > 0 {
        let _ = writeln!(
            std::io::stderr(),
            "resident-java-driver: stopping the build in flight"
        );
        // SAFETY: an unreaped child of this process: reaping it takes this slot.
        unsafe {
            libc::kill(slot.pid, libc::SIGKILL);
        }
    }
    daemons.stop();
    std::process::exit(code);
}

/// Spawn `command` and register the child in the same critical section, unless a stop has
/// begun: a stop then either finds the child registered or keeps it from starting.
fn spawn(command: &mut Command) -> Result<std::process::Child> {
    hold("spawn");
    mark("spawning");
    let mut slot = child_slot();
    ensure!(!slot.stopping, "resident-java-driver: stopping");
    let child = command
        .spawn()
        .with_context(|| format!("spawn {}", command.get_program().to_string_lossy()))?;
    slot.pid = child.id() as i32;
    Ok(child)
}

/// Reap `child` if it has exited (`block`: wait for it), clearing [`CHILD`] in the same critical
/// section. A test-support hook can hold the driver just after a reap.
fn reap(child: &mut std::process::Child, block: bool) -> std::io::Result<Option<ExitStatus>> {
    let mut slot = child_slot();
    let status = if block {
        Some(child.wait()?)
    } else {
        child.try_wait()?
    };
    if status.is_some() {
        slot.pid = 0;
        drop(slot);
        reaped_hook();
    }
    Ok(status)
}

/// Test support: with `TRELLIS_TEST_JAVA_DRIVER_HOLD=<dir>`, the driver creates `<dir>/<point>`
/// and waits until `<dir>/<point>.go` exists. The points: `spawn`, before a child is spawned,
/// and `stopping`, once a stop holds the child slot.
fn hold(point: &str) {
    #[cfg(feature = "test-support")]
    if let Some(dir) = std::env::var_os("TRELLIS_TEST_JAVA_DRIVER_HOLD") {
        let dir = PathBuf::from(dir);
        let _ = fs::write(dir.join(point), b"");
        let go = dir.join(format!("{point}.go"));
        while !go.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[cfg(not(feature = "test-support"))]
    let _ = point;
}

/// Test support: with `TRELLIS_TEST_JAVA_DRIVER_HOLD=<dir>`, create `<dir>/<point>`.
fn mark(point: &str) {
    #[cfg(feature = "test-support")]
    if let Some(dir) = std::env::var_os("TRELLIS_TEST_JAVA_DRIVER_HOLD") {
        let _ = fs::write(PathBuf::from(dir).join(point), b"");
    }
    #[cfg(not(feature = "test-support"))]
    let _ = point;
}

/// Test support: with `TRELLIS_TEST_JAVA_DRIVER_REAPED=<path>`, after a child is reaped the
/// driver creates `<path>` and waits until `<path>.go` exists, so a stop can be sent there.
fn reaped_hook() {
    #[cfg(feature = "test-support")]
    if let Some(path) = std::env::var_os("TRELLIS_TEST_JAVA_DRIVER_REAPED") {
        let path = PathBuf::from(path);
        let go = path.with_extension("go");
        let _ = fs::write(&path, b"");
        while !go.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = fs::remove_file(&go);
    }
}

/// The write end of the pipe the signal handler reports to.
static SIGNAL_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

extern "C" fn on_signal(signal: libc::c_int) {
    let byte = signal as u8;
    let fd = SIGNAL_PIPE.load(std::sync::atomic::Ordering::SeqCst);
    // SAFETY: write(2) of one byte from the stack is async-signal-safe.
    unsafe {
        libc::write(fd, (&raw const byte).cast(), 1);
    }
}

/// The PID a Gradle daemon registry's log file names: `daemon-<pid>.out.log`.
pub(crate) fn registry_pid(name: &str) -> Option<i32> {
    name.strip_prefix("daemon-")?
        .strip_suffix(".out.log")?
        .parse()
        .ok()
        .filter(|pid| *pid > 0)
}

fn send(out: &mut dyn Write, value: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    out.write_all(&bytes)
        .and_then(|()| out.flush())
        .context("resident-java-driver: write")
}

// --- Input ---

enum Line {
    Text(String),
    End,
    Failed(String),
}

/// Stdin, read on its own thread so a cancel can arrive while a build runs.
fn read_lines() -> Receiver<Line> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = stdin.lock();
        loop {
            let mut line = Vec::new();
            let read = (&mut reader)
                .take(MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut line);
            let message = match read {
                Ok(0) => Line::End,
                Ok(_) if line.last() != Some(&b'\n') => {
                    if line.len() > MAX_LINE {
                        Line::Failed("request line over 1 MiB".to_owned())
                    } else {
                        Line::End
                    }
                }
                Ok(_) => {
                    line.pop();
                    match String::from_utf8(line) {
                        Ok(text) => Line::Text(text),
                        Err(_) => Line::Failed("request line is not UTF-8".to_owned()),
                    }
                }
                Err(error) => Line::Failed(format!("read: {error}")),
            };
            let last = !matches!(message, Line::Text(_));
            if sender.send(message).is_err() || last {
                return;
            }
        }
    });
    receiver
}

struct Input {
    receiver: Receiver<Line>,
    /// Lines that arrived while a request was in flight, other than its cancel.
    pending: VecDeque<String>,
}

impl Input {
    /// The next request line, or `None` at end of input.
    fn next(&mut self) -> Result<Option<String>> {
        loop {
            let line = match self.pending.pop_front() {
                Some(line) => line,
                None => match self.receiver.recv() {
                    Ok(Line::Text(line)) => line,
                    Ok(Line::End) | Err(_) => return Ok(None),
                    Ok(Line::Failed(reason)) => bail!("resident-java-driver: {reason}"),
                },
            };
            if line.trim().is_empty() {
                continue;
            }
            // A cancel of a request already answered is stale (#1419 A2).
            if is_cancel(&line).is_some() {
                continue;
            }
            return Ok(Some(line));
        }
    }

    /// Whether a cancel of request `id` arrived, waiting at most `wait`. Other lines are kept.
    fn cancelled(&mut self, id: &str, wait: Duration) -> bool {
        match self.receiver.recv_timeout(wait) {
            Ok(Line::Text(line)) => {
                if is_cancel(&line).as_deref() == Some(id) {
                    return true;
                }
                self.pending.push_back(line);
                false
            }
            // End of input: the server is being stopped; the build is stopped with it.
            Ok(Line::End | Line::Failed(_)) | Err(RecvTimeoutError::Disconnected) => true,
            Err(RecvTimeoutError::Timeout) => false,
        }
    }
}

/// The request ID a cancel line names.
fn is_cancel(line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line).ok()?;
    (value.get("op").and_then(Value::as_str) == Some("cancel"))
        .then(|| value.get("id").and_then(Value::as_str).map(str::to_owned))
        .flatten()
}

// --- Requests ---

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Op {
    Full,
    Delta { from: String, base: String },
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Request {
    pub id: String,
    pub revision: String,
    pub op: Op,
    pub changed: Vec<String>,
    pub added: Vec<String>,
    pub deleted: Vec<String>,
}

fn relative_paths(value: Option<&Value>) -> Option<Vec<String>> {
    let Some(value) = value else {
        return Some(Vec::new());
    };
    value
        .as_array()?
        .iter()
        .map(|path| {
            let path = path.as_str()?;
            let valid = !path.is_empty()
                && path.len() <= 4096
                && !path.starts_with('/')
                && !path.contains('\0')
                && path.split('/').all(|part| !part.is_empty() && part != "..");
            valid.then(|| path.to_owned())
        })
        .collect()
}

/// Parse a request line. The output must be `out/<id>.scip`, and the ID ASCII alphanumeric.
pub(crate) fn parse_request(line: &str) -> Result<Request> {
    let invalid = || anyhow!("invalid request");
    let value: Value = serde_json::from_str(line).map_err(|_| invalid())?;
    let text = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty() && text.len() <= 4096)
            .map(str::to_owned)
    };
    ensure!(value.get("v") == Some(&json!(PROTOCOL)), invalid());
    let id = text("id").ok_or_else(invalid)?;
    ensure!(
        id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric()),
        invalid()
    );
    ensure!(
        text("output").as_deref() == Some(format!("out/{id}.scip").as_str()),
        invalid()
    );
    let revision = text("revision").ok_or_else(invalid)?;
    let op = match value.get("op").and_then(Value::as_str) {
        Some("full") => Op::Full,
        Some("delta") => Op::Delta {
            from: text("from").ok_or_else(invalid)?,
            base: text("base").ok_or_else(invalid)?,
        },
        _ => return Err(invalid()),
    };
    Ok(Request {
        id,
        revision,
        op,
        changed: relative_paths(value.get("changed")).ok_or_else(invalid)?,
        added: relative_paths(value.get("added")).ok_or_else(invalid)?,
        deleted: relative_paths(value.get("deleted")).ok_or_else(invalid)?,
    })
}

// --- State ---

/// The full emission the delta's base batch is, and what changed since.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Base {
    pub revision: String,
    /// Each document of the base emission: path to the SHA-256 of its `Document` message.
    pub documents: BTreeMap<String, [u8; 32]>,
    /// Documents a step since the base changed or added, and not deleted since.
    pub touched: BTreeSet<String>,
}

impl Base {
    /// Apply a step's document lists.
    pub fn apply(&mut self, changed: &[String], added: &[String], deleted: &[String]) {
        self.touched.extend(changed.iter().cloned());
        self.touched.extend(added.iter().cloned());
        for path in deleted {
            self.touched.remove(path);
        }
    }

    /// The documents a delta at this point re-emits, from the current aggregate: every document
    /// whose bytes differ from the base's, every touched document, and every base document that
    /// is no longer emitted while its source still `exists`.
    pub fn reemitted(
        &self,
        aggregate: &BTreeMap<String, [u8; 32]>,
        exists: &dyn Fn(&str) -> bool,
    ) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = self.touched.clone();
        for (path, hash) in aggregate {
            if self.documents.get(path) != Some(hash) {
                out.insert(path.clone());
            }
        }
        for path in self.documents.keys() {
            if !aggregate.contains_key(path) && exists(path) {
                out.insert(path.clone());
            }
        }
        out
    }
}

#[derive(Debug, Default)]
struct State {
    /// The revision of the last completed emission.
    revision: Option<String>,
    base: Option<Base>,
}

enum Ran {
    Exited(ExitStatus),
    Cancelled,
}

struct Driver {
    config: Config,
    checkout: PathBuf,
    targetroot: PathBuf,
    gradle_dir: PathBuf,
    init_script: PathBuf,
    engine: String,
    state: State,
}

/// What a request ended with, before it becomes a reply line.
enum Outcome {
    Full {
        reason: Option<String>,
    },
    Delta {
        reemitted: BTreeSet<String>,
        emitted: BTreeSet<String>,
    },
    StateMismatch,
    Cancelled,
    BuildFailed {
        reason: String,
        tail: Vec<String>,
    },
}

impl Driver {
    fn prepare(config: Config, checkout: PathBuf) -> Result<Self> {
        let server = &config.server;
        for path in [server.as_path(), checkout.as_path()] {
            let text = path
                .to_str()
                .ok_or_else(|| anyhow!("resident-java-driver: non-UTF-8 path"))?;
            // The init script quotes paths in single-quoted Groovy strings, and scip-java's javac
            // plugin splits its argument on whitespace.
            ensure!(
                !text.contains(['\'', '\\', '\n', '\r', ' ', '\t']),
                "resident-java-driver: unsupported path"
            );
        }
        let gradle_dir = server.join("gradle");
        let targetroot = server.join("targetroot");
        for dir in [&gradle_dir, &targetroot, &gradle_dir.join("daemon")] {
            fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        }
        let jars = extract_embedded(&config.launcher, &gradle_dir)?;
        let init = INIT_TEMPLATE
            .replace("@GRADLE_PLUGIN_JAR@", &jars[0].to_string_lossy())
            .replace("@SCIP_PLUGIN_JAR@", &jars[1].to_string_lossy())
            .replace("@TARGETROOT@", &targetroot.to_string_lossy());
        let init_script = gradle_dir.join("resident-init.gradle");
        fs::write(&init_script, init).context("write the init script")?;
        let engine = launcher_version(&config.launcher)?;
        Ok(Self {
            config,
            checkout,
            targetroot,
            gradle_dir,
            init_script,
            engine,
            state: State::default(),
        })
    }

    fn handle(&mut self, line: &str, input: &mut Input) -> Value {
        let request = match parse_request(line) {
            Ok(request) => request,
            Err(error) => {
                let id = serde_json::from_str::<Value>(line)
                    .ok()
                    .and_then(|value| value.get("id").and_then(Value::as_str).map(str::to_owned));
                return json!({"v": PROTOCOL, "id": id, "type": "error", "code": "request",
                               "message": error.to_string()});
            }
        };
        let id = request.id.clone();
        let outcome = self.request(&request, input);
        // The use's scratch aggregate never outlives it: an emitted one was moved or copied out,
        // and a refused, cancelled or failed one is not kept, as the server is.
        let _ = fs::remove_file(self.scratch(&id));
        match outcome {
            Ok(outcome) => self.reply(&request, outcome),
            Err(error) => {
                // Whatever the target root holds now is not an emission the driver can stand on.
                self.state = State::default();
                let _ = writeln!(std::io::stderr(), "resident-java-driver: {error:#}");
                // A bound the use broke is the run's typed outcome, as a batch run's would be.
                if error.to_string() == ARTIFACT_LIMIT {
                    return json!({"v": PROTOCOL, "id": id, "type": "limitExceeded",
                                  "limit": "producer artifact bytes"});
                }
                json!({"v": PROTOCOL, "id": id, "type": "error", "code": "internal",
                       "message": format!("{error:#}").chars().take(4096).collect::<String>()})
            }
        }
    }

    /// Where a use's aggregate is written before it is checked: `tmp/<id>.scip`.
    fn scratch(&self, id: &str) -> PathBuf {
        self.config.server.join(format!("tmp/{id}.scip"))
    }

    fn reply(&self, request: &Request, outcome: Outcome) -> Value {
        let id = &request.id;
        match outcome {
            Outcome::Full { reason } => {
                let mut reply = json!({"v": PROTOCOL, "id": id, "type": "done", "mode": "full",
                                       ENGINE_KEY: self.engine});
                if let Some(reason) = reason {
                    reply["reason"] = json!(reason);
                }
                reply
            }
            Outcome::Delta { reemitted, emitted } => {
                json!({"v": PROTOCOL, "id": id, "type": "done", "mode": "delta",
                       ENGINE_KEY: self.engine, "reemitted": reemitted, "emitted": emitted})
            }
            Outcome::StateMismatch => json!({"v": PROTOCOL, "id": id, "type": "stateMismatch",
                                             "revision": self.state.revision}),
            Outcome::Cancelled => json!({"v": PROTOCOL, "id": id, "type": "cancelled",
                                         "revision": null}),
            Outcome::BuildFailed { reason, tail } => json!({"v": PROTOCOL, "id": id,
                "type": "buildFailed", "reason": reason, "tail": tail}),
        }
    }

    fn request(&mut self, request: &Request, input: &mut Input) -> Result<Outcome> {
        let output = self.config.server.join(format!("out/{}.scip", request.id));
        let (from, base_revision) = match &request.op {
            Op::Full => return self.full(request, &output, input),
            Op::Delta { from, base } => (from, base),
        };
        if self.state.revision.as_deref() != Some(from.as_str()) {
            return Ok(Outcome::StateMismatch);
        }
        // The step is applied whatever comes of it: from here the driver holds no emission
        // until this request completes.
        self.state.revision = None;
        let Some(mut base) = self.state.base.take() else {
            return Ok(Outcome::StateMismatch);
        };
        base.apply(&request.changed, &request.added, &request.deleted);
        let build = self.gradle(&["scipCompileAll"], &request.id, input)?;
        match build {
            Build::Cancelled => Ok(Outcome::Cancelled),
            Build::Failed { reason, tail } => Ok(Outcome::BuildFailed { reason, tail }),
            Build::Done { full_recompile } => {
                self.prune()?;
                let aggregate = self.scratch(&request.id);
                if self.aggregate(&aggregate, &request.id, input)? {
                    return Ok(Outcome::Cancelled);
                }
                let documents = scan_index(&aggregate)?;
                let hashes: BTreeMap<String, [u8; 32]> = documents
                    .iter()
                    .filter_map(|field| field.document.clone())
                    .collect();
                let escalate = |reason: String, this: &mut Self| -> Result<Outcome> {
                    fs::rename(&aggregate, &output).context("move the aggregate")?;
                    this.state.base = Some(Base {
                        revision: request.revision.clone(),
                        documents: hashes.clone(),
                        touched: BTreeSet::new(),
                    });
                    this.state.revision = Some(request.revision.clone());
                    Ok(Outcome::Full {
                        reason: Some(reason),
                    })
                };
                if let Some(task) = full_recompile {
                    return escalate(format!("full recompile of {task}"), self);
                }
                if base.revision != *base_revision {
                    return escalate("unknown base".to_owned(), self);
                }
                let checkout = self.checkout.clone();
                let reemitted = base.reemitted(&hashes, &|path| checkout.join(path).is_file());
                let emitted: BTreeSet<String> = reemitted
                    .iter()
                    .filter(|path| hashes.contains_key(*path))
                    .cloned()
                    .collect();
                if emitted.is_empty() {
                    return escalate("empty delta".to_owned(), self);
                }
                write_selected(&aggregate, &documents, &emitted, &output)?;
                let _ = fs::remove_file(&aggregate);
                self.state.base = Some(base);
                self.state.revision = Some(request.revision.clone());
                Ok(Outcome::Delta { reemitted, emitted })
            }
        }
    }

    /// A full emission from a fresh state (C4): an emptied target root, a clean build that
    /// writes `dependencies.txt` again, then the whole target root aggregated.
    fn full(&mut self, request: &Request, output: &Path, input: &mut Input) -> Result<Outcome> {
        self.state = State::default();
        if self.targetroot.exists() {
            fs::remove_dir_all(&self.targetroot).context("empty the target root")?;
        }
        fs::create_dir_all(&self.targetroot).context("create the target root")?;
        let build = self.gradle(
            &["clean", "scipPrintDependencies", "scipCompileAll"],
            &request.id,
            input,
        )?;
        match build {
            Build::Cancelled => return Ok(Outcome::Cancelled),
            Build::Failed { reason, tail } => return Ok(Outcome::BuildFailed { reason, tail }),
            Build::Done { .. } => {}
        }
        let aggregate = self.scratch(&request.id);
        if self.aggregate(&aggregate, &request.id, input)? {
            return Ok(Outcome::Cancelled);
        }
        let documents = scan_index(&aggregate)?
            .into_iter()
            .filter_map(|field| field.document)
            .collect();
        fs::rename(&aggregate, output).context("move the aggregate")?;
        self.state = State {
            revision: Some(request.revision.clone()),
            base: Some(Base {
                revision: request.revision.clone(),
                documents,
                touched: BTreeSet::new(),
            }),
        };
        Ok(Outcome::Full { reason: None })
    }

    /// Remove every shard whose source is not a file in the checkout: a deleted source's, and a
    /// generated source's that the build no longer writes. The javac plugin removes a shard only
    /// when it compiles that source again.
    fn prune(&self) -> Result<()> {
        let root = self.targetroot.join("META-INF/scip");
        for shard in shards(&root)? {
            if !self.checkout.join(&shard).is_file() {
                fs::remove_file(root.join(format!("{shard}.scip")))
                    .context("remove a stale shard")?;
            }
        }
        Ok(())
    }

    fn gradle_command(&self, tasks: &[&str]) -> Command {
        let mut command = program(&self.config.build);
        command
            .current_dir(&self.checkout)
            .arg("--daemon")
            .arg(format!(
                "-Dorg.gradle.daemon.registry.base={}",
                self.gradle_dir.join("daemon").display()
            ))
            .arg(format!(
                "-Dorg.gradle.daemon.idletimeout={DAEMON_IDLE_MILLIS}"
            ))
            .arg("--init-script")
            .arg(&self.init_script)
            .args([
                "--no-build-cache",
                "--no-configuration-cache",
                "--console=plain",
                "--info",
            ]);
        for task in &self.config.exclude_tasks {
            command.arg("-x").arg(task);
        }
        command.args(tasks);
        command
    }

    /// One build on the warm daemon, its output in `gradle/build.log` (bounded), scanned as it
    /// streams for Gradle's decisions.
    fn gradle(&self, tasks: &[&str], id: &str, input: &mut Input) -> Result<Build> {
        let log = self.gradle_dir.join("build.log");
        let started = Instant::now();
        let (ran, scan) = run(self.gradle_command(tasks), &log, id, input)?;
        let _ = writeln!(
            std::io::stderr(),
            "resident-java-driver: gradle {} in {:.2}s",
            tasks.join(" "),
            started.elapsed().as_secs_f64()
        );
        match ran {
            Ran::Cancelled => Ok(Build::Cancelled),
            Ran::Exited(status) if !status.success() => {
                for line in &scan.failed {
                    let _ = writeln!(std::io::stderr(), "resident-java-driver: {line}");
                }
                Ok(Build::Failed {
                    reason: if scan.busy {
                        "build_tool_busy"
                    } else {
                        "build failed"
                    }
                    .to_owned(),
                    tail: scan.tail.into_iter().collect(),
                })
            }
            Ran::Exited(_) => {
                if let Some((task, cause)) = &scan.full_recompile {
                    let _ = writeln!(
                        std::io::stderr(),
                        "resident-java-driver: full recompilation of {task}: {cause}"
                    );
                }
                Ok(Build::Done {
                    full_recompile: scan.full_recompile.map(|(task, _)| task),
                })
            }
        }
    }

    /// `scip-java aggregate` of the whole target root into `output`; true when cancelled.
    fn aggregate(&self, output: &Path, id: &str, input: &mut Input) -> Result<bool> {
        let mut command = program(&self.config.launcher);
        command
            .current_dir(&self.checkout)
            .arg("aggregate")
            .arg("--output")
            .arg(output)
            .arg("--targetroot")
            .arg(&self.targetroot);
        let log = self.gradle_dir.join("aggregate.log");
        let started = Instant::now();
        match run(command, &log, id, input)?.0 {
            Ran::Cancelled => Ok(true),
            Ran::Exited(status) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "resident-java-driver: aggregate in {:.2}s",
                    started.elapsed().as_secs_f64()
                );
                ensure!(
                    status.success(),
                    "scip-java aggregate failed ({status}); see gradle/aggregate.log"
                );
                // The existing artifact bound (#1420 bounds) holds for the aggregate the driver
                // reads, before anything of it is parsed.
                check_artifact(output, artifact_bytes())?;
                Ok(false)
            }
        }
    }
}

enum Build {
    Done { full_recompile: Option<String> },
    Failed { reason: String, tail: Vec<String> },
    Cancelled,
}

/// The most bytes of one line of a child's output the driver reads; the rest of the line is
/// skipped.
const MAX_OUTPUT_LINE: usize = 16 * 1024;
/// How many of a build's last output lines a failure carries (as a run's stderr tail).
const TAIL_LINES: usize = 20;
/// How long the output of an exited child may still drain.
const DRAIN: Duration = Duration::from_secs(2);

/// The bound on a log file and on an aggregate the driver reads: the producer run limits'
/// (`exec::Limits`, T09 Bounds).
fn limits() -> super::exec::Limits {
    let limits = super::exec::Limits::default();
    #[cfg(feature = "test-support")]
    let limits = limits.with_test_overrides();
    limits
}

fn log_bytes() -> u64 {
    limits().log_bytes
}

fn artifact_bytes() -> u64 {
    limits().artifact_bytes
}

/// The typed error of an aggregate over the artifact bound.
const ARTIFACT_LIMIT: &str = "limit_exceeded: producer artifact bytes";

/// An aggregate the driver reads must be within the artifact bound.
pub(crate) fn check_artifact(path: &Path, limit: u64) -> Result<()> {
    let length = fs::metadata(path).context("read the aggregate")?.len();
    ensure!(length <= limit, ARTIFACT_LIMIT);
    Ok(())
}

/// What the driver reads from a build's output as it streams: Gradle's full-recompilation
/// decision, its lock timeout, its `FAILED` lines and the last lines.
#[derive(Debug, Default)]
pub(crate) struct Scan {
    task: String,
    pub full_recompile: Option<(String, String)>,
    pub busy: bool,
    pub failed: Vec<String>,
    pub tail: VecDeque<String>,
}

impl Scan {
    pub(crate) fn line(&mut self, line: &str) {
        let line = line.trim();
        if let Some(header) = line.strip_prefix("> Task ") {
            self.task = header.split_whitespace().next().unwrap_or("").to_owned();
        }
        if self.full_recompile.is_none() {
            if let Some(rest) = line
                .split("require a full rebuild for incremental task '")
                .nth(1)
            {
                let name = rest.split('\'').next().unwrap_or("").to_owned();
                self.full_recompile = Some((name, line.chars().take(256).collect()));
            } else if line.starts_with("Full recompilation is required because") {
                self.full_recompile = Some((self.task.clone(), line.chars().take(256).collect()));
            }
        }
        if line.contains("Timeout waiting to lock") {
            self.busy = true;
        }
        if line.contains("FAILED") && self.failed.len() < 8 {
            self.failed.push(line.chars().take(256).collect());
        }
        if !line.is_empty() {
            if self.tail.len() == TAIL_LINES {
                self.tail.pop_front();
            }
            self.tail.push_back(line.chars().take(512).collect());
        }
    }
}

/// The scan of a whole log text, for tests.
#[cfg(test)]
pub(crate) fn scan_text(text: &str) -> Scan {
    let mut scan = Scan::default();
    for line in text.lines() {
        scan.line(line);
    }
    scan
}

/// Where both of a child's output streams go: the log file, up to [`log_bytes`] (the rest is
/// counted, not written), and the scan.
struct Capture {
    file: fs::File,
    written: u64,
    scan: Scan,
}

/// Read `stream` line by line into `capture`, each line at most [`MAX_OUTPUT_LINE`] bytes (the
/// rest of a longer line is skipped), until end of input or `stop`: the stream is polled, so a
/// descendant that keeps it open cannot hold the reader.
fn drain(
    mut stream: impl Read + std::os::fd::AsRawFd,
    capture: &std::sync::Mutex<Capture>,
    stop: &std::sync::atomic::AtomicBool,
) {
    let fd = stream.as_raw_fd();
    let mut line: Vec<u8> = Vec::new();
    let mut skipping = false;
    let mut chunk = [0_u8; 8192];
    let emit = |line: &mut Vec<u8>| {
        if let Ok(mut capture) = capture.lock() {
            let budget = log_bytes().saturating_sub(capture.written);
            let take = (line.len() as u64).min(budget) as usize;
            if take > 0 {
                let _ = capture.file.write_all(&line[..take]);
            }
            capture.written = capture.written.saturating_add(line.len() as u64);
            capture.scan.line(&String::from_utf8_lossy(line));
        }
        line.clear();
    };
    while !stop.load(std::sync::atomic::Ordering::SeqCst) {
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd, owned by this frame.
        let ready = unsafe { libc::poll(&raw mut poll, 1, 100) };
        if ready <= 0 {
            continue;
        }
        let read = match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        for &byte in &chunk[..read] {
            if byte == b'\n' {
                if !skipping {
                    line.push(b'\n');
                    emit(&mut line);
                }
                skipping = false;
                line.clear();
            } else if !skipping {
                line.push(byte);
                if line.len() >= MAX_OUTPUT_LINE {
                    line.push(b'\n');
                    emit(&mut line);
                    skipping = true;
                }
            }
        }
    }
    if !line.is_empty() {
        emit(&mut line);
    }
}

/// Run `command` with its output in `log` (bounded) and scanned, watching for a cancel of
/// request `id`. A cancel interrupts the process (Gradle's client then cancels the build in its
/// daemon), and kills it when it has not exited within [`INTERRUPT_GRACE`].
fn run(mut command: Command, log: &Path, id: &str, input: &mut Input) -> Result<(Ran, Scan)> {
    let file = fs::File::create(log).with_context(|| format!("create {}", log.display()))?;
    let capture = std::sync::Arc::new(std::sync::Mutex::new(Capture {
        file,
        written: 0,
        scan: Scan::default(),
    }));
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn(&mut command)?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (done, drained) = mpsc::channel();
    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let (capture, stop, done) = (capture.clone(), stop.clone(), done.clone());
        readers.push(std::thread::spawn(move || {
            drain(stdout, &capture, &stop);
            let _ = done.send(());
        }));
    }
    if let Some(stderr) = child.stderr.take() {
        let (capture, stop, done) = (capture.clone(), stop.clone(), done.clone());
        readers.push(std::thread::spawn(move || {
            drain(stderr, &capture, &stop);
            let _ = done.send(());
        }));
    }
    drop(done);
    let ran = loop {
        if let Some(status) = reap(&mut child, false)? {
            break Ran::Exited(status);
        }
        if input.cancelled(id, Duration::from_millis(50)) {
            // SAFETY: the child is ours and not yet reaped (only this thread reaps it), so its
            // PID is still its own.
            unsafe {
                libc::kill(child.id() as i32, libc::SIGINT);
            }
            let deadline = Instant::now() + INTERRUPT_GRACE;
            let mut exited = false;
            while Instant::now() < deadline {
                if reap(&mut child, false)?.is_some() {
                    exited = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if !exited {
                let _ = child.kill();
                let _ = reap(&mut child, true);
            }
            break Ran::Cancelled;
        }
    };
    // The output still in the pipes, within a bound; then the readers are stopped and joined, so
    // nothing of this use outlives it, even when a descendant keeps a stream open.
    let deadline = Instant::now() + DRAIN;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match drained.recv_timeout(left) {
            Ok(()) => {}
            Err(_) => break,
        }
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    for reader in readers {
        let _ = reader.join();
    }
    let scan = capture
        .lock()
        .map(|mut capture| std::mem::take(&mut capture.scan))
        .unwrap_or_default();
    Ok((ran, scan))
}

/// A command for `path`: the build launcher or the scip-java launcher, the only programs the
/// driver runs (the one spawn site of the driver process, #1547).
fn program(path: &Path) -> Command {
    Command::new(path)
}

/// Every shard under `root` (`META-INF/scip`), as the source path it stands for.
fn shards(root: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    let mut seen = 0_usize;
    while let Some((dir, prefix)) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("read {}", dir.display())),
        };
        for entry in entries {
            let entry = entry?;
            seen += 1;
            ensure!(
                seen <= MAX_SHARD_ENTRIES,
                "too many shards in the target root"
            );
            let name = entry.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| anyhow!("non-UTF-8 shard path"))?
                .to_owned();
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push((entry.path(), relative));
            } else if let Some(source) = relative.strip_suffix(".scip")
                && kind.is_file()
            {
                out.push(source.to_owned());
            }
        }
    }
    out.sort();
    Ok(out)
}

// --- SCIP ---

/// One top-level field of a SCIP `Index`: where its bytes are, and for a `Document` (field 2)
/// its relative path and the SHA-256 of its message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct IndexField {
    pub start: u64,
    pub len: u64,
    pub document: Option<(String, [u8; 32])>,
}

fn varint(reader: &mut dyn Read, read: &mut u64) -> Result<Option<u64>> {
    let mut value = 0_u64;
    for shift in (0..64).step_by(7) {
        let mut byte = [0_u8];
        if reader.read(&mut byte)? == 0 {
            ensure!(shift == 0, "truncated SCIP varint");
            return Ok(None);
        }
        *read += 1;
        value |= u64::from(byte[0] & 0x7f) << shift;
        if byte[0] < 0x80 {
            return Ok(Some(value));
        }
    }
    bail!("SCIP varint over 64 bits")
}

fn varint_slice(bytes: &[u8], at: &mut usize) -> Result<u64> {
    let mut value = 0_u64;
    for shift in (0..64).step_by(7) {
        let byte = *bytes
            .get(*at)
            .ok_or_else(|| anyhow!("truncated SCIP varint"))?;
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    bail!("SCIP varint over 64 bits")
}

/// A `Document` message's `relative_path` (field 1).
fn document_path(message: &[u8]) -> Result<String> {
    let mut at = 0;
    while at < message.len() {
        let key = varint_slice(message, &mut at)?;
        let (field, wire) = (key >> 3, key & 7);
        match wire {
            0 => {
                varint_slice(message, &mut at)?;
            }
            1 => at += 8,
            5 => at += 4,
            2 => {
                let len = usize::try_from(varint_slice(message, &mut at)?)?;
                let end = at
                    .checked_add(len)
                    .filter(|end| *end <= message.len())
                    .ok_or_else(|| anyhow!("truncated SCIP field"))?;
                if field == 1 {
                    return String::from_utf8(message[at..end].to_vec())
                        .map_err(|_| anyhow!("SCIP document path is not UTF-8"));
                }
                at = end;
            }
            other => bail!("SCIP wire type {other}"),
        }
    }
    bail!("SCIP document without a path")
}

/// The top-level fields of the index at `path`, read as a stream: one document at a time is
/// held in memory.
pub(crate) fn scan_index(path: &Path) -> Result<Vec<IndexField>> {
    let file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let total = file.metadata()?.len();
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let mut at = 0_u64;
    let mut fields = Vec::new();
    loop {
        let start = at;
        let Some(key) = varint(&mut reader, &mut at)? else {
            break;
        };
        let (field, wire) = (key >> 3, key & 7);
        let body_len = match wire {
            0 => {
                varint(&mut reader, &mut at)?.ok_or_else(|| anyhow!("truncated SCIP varint"))?;
                0
            }
            1 => 8,
            5 => 4,
            2 => varint(&mut reader, &mut at)?.ok_or_else(|| anyhow!("truncated SCIP field"))?,
            other => bail!("SCIP wire type {other}"),
        };
        let end = at
            .checked_add(body_len)
            .filter(|end| *end <= total)
            .ok_or_else(|| anyhow!("truncated SCIP field"))?;
        let document = if field == 2 && wire == 2 {
            let mut message = vec![0; usize::try_from(body_len)?];
            reader.read_exact(&mut message)?;
            let path = document_path(&message)?;
            Some((path, Sha256::digest(&message).into()))
        } else {
            std::io::copy(&mut (&mut reader).take(body_len), &mut std::io::sink())?;
            None
        };
        at = end;
        fields.push(IndexField {
            start,
            len: at - start,
            document,
        });
    }
    Ok(fields)
}

/// Write `source` to `output` without the documents outside `keep`; every other field keeps
/// its exact bytes and order.
pub(crate) fn write_selected(
    source: &Path,
    fields: &[IndexField],
    keep: &BTreeSet<String>,
    output: &Path,
) -> Result<()> {
    let mut input = fs::File::open(source).with_context(|| format!("open {}", source.display()))?;
    let partial = output.with_extension("scip.partial");
    {
        let file = fs::File::create(&partial).context("create the delta artifact")?;
        let mut writer = std::io::BufWriter::new(file);
        for field in fields {
            if let Some((path, _)) = &field.document
                && !keep.contains(path)
            {
                continue;
            }
            input.seek(SeekFrom::Start(field.start))?;
            std::io::copy(&mut (&mut input).take(field.len), &mut writer)?;
        }
        writer.flush()?;
    }
    fs::rename(&partial, output).context("move the delta artifact")
}

// --- The launcher ---

/// scip-java's version text, from `<launcher> --version` (`scip-java version <text>`).
fn launcher_version(launcher: &Path) -> Result<String> {
    let output = program(launcher)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .context("run scip-java --version")?;
    ensure!(output.status.success(), "scip-java --version failed");
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .find_map(|line| line.trim().strip_prefix("scip-java version "))
        .map(|version| version.trim().to_owned())
        .filter(|version| !version.is_empty() && version.len() <= 64)
        .ok_or_else(|| anyhow!("scip-java --version: no version"))
}

/// Write the launcher's embedded Gradle plugin and javac plugin jars into `dir`, returning
/// their paths in [`EMBEDDED`] order. The launcher is a shell-prefixed zip; its pinned hash
/// covers these bytes.
fn extract_embedded(launcher: &Path, dir: &Path) -> Result<Vec<PathBuf>> {
    let length = fs::metadata(launcher)
        .context("read the scip-java launcher")?
        .len();
    ensure!(length <= MAX_LAUNCHER_BYTES, "scip-java launcher too large");
    let bytes = fs::read(launcher).context("read the scip-java launcher")?;
    let entries = zip_entries(&bytes, &EMBEDDED)?;
    let mut paths = Vec::new();
    for name in EMBEDDED {
        let data = entries
            .get(name)
            .ok_or_else(|| anyhow!("scip-java launcher has no {name}"))?;
        let path = dir.join(name);
        fs::write(&path, data).with_context(|| format!("write {name}"))?;
        paths.push(path);
    }
    Ok(paths)
}

fn u16_at(bytes: &[u8], at: usize) -> Result<u16> {
    let slice = bytes
        .get(at..at + 2)
        .ok_or_else(|| anyhow!("truncated zip"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32> {
    let slice = bytes
        .get(at..at + 4)
        .ok_or_else(|| anyhow!("truncated zip"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn u64_at(bytes: &[u8], at: usize) -> Result<u64> {
    let slice = bytes
        .get(at..at + 8)
        .ok_or_else(|| anyhow!("truncated zip"))?;
    let mut array = [0_u8; 8];
    array.copy_from_slice(slice);
    Ok(u64::from_le_bytes(array))
}

/// The named entries of the zip archive `bytes`, which may carry a prefix (a shell script)
/// before the archive: offsets are found through the central directory's own position. Stored
/// and deflated entries are read, with their sizes and CRC-32 checked.
pub(crate) fn zip_entries(bytes: &[u8], names: &[&str]) -> Result<BTreeMap<String, Vec<u8>>> {
    const EOCD: u32 = 0x0605_4b50;
    const ZIP64_LOCATOR: u32 = 0x0706_4b50;
    const ZIP64_EOCD: u32 = 0x0606_4b50;
    const CENTRAL: u32 = 0x0201_4b50;
    const LOCAL: u32 = 0x0403_4b50;
    ensure!(bytes.len() >= 22, "not a zip archive");
    let lowest = bytes.len().saturating_sub(22 + 65_535);
    let eocd = (lowest..=bytes.len() - 22)
        .rev()
        .find(|at| u32_at(bytes, *at).ok() == Some(EOCD))
        .ok_or_else(|| anyhow!("not a zip archive"))?;
    let mut entries = u64::from(u16_at(bytes, eocd + 10)?);
    let mut cd_size = u64::from(u32_at(bytes, eocd + 12)?);
    let mut cd_offset = u64::from(u32_at(bytes, eocd + 16)?);
    // The central directory ends where the (zip64) end record starts.
    let mut cd_end = eocd as u64;
    if eocd >= 20 && u32_at(bytes, eocd - 20)? == ZIP64_LOCATOR {
        // The zip64 end record sits just before its locator; find it there whatever the prefix.
        let record = (0..eocd - 20)
            .rev()
            .take(4096)
            .find(|at| u32_at(bytes, *at).ok() == Some(ZIP64_EOCD))
            .ok_or_else(|| anyhow!("zip64 end record missing"))?;
        entries = u64_at(bytes, record + 32)?;
        cd_size = u64_at(bytes, record + 40)?;
        cd_offset = u64_at(bytes, record + 48)?;
        cd_end = record as u64;
    }
    let cd_start = cd_end
        .checked_sub(cd_size)
        .ok_or_else(|| anyhow!("zip central directory"))?;
    // The prefix before the archive: recorded offsets are relative to the archive's start.
    let shift = cd_start
        .checked_sub(cd_offset)
        .ok_or_else(|| anyhow!("zip central directory"))?;
    let mut wanted: BTreeSet<&str> = names.iter().copied().collect();
    let mut found = BTreeMap::new();
    let mut at = usize::try_from(cd_start)?;
    for _ in 0..entries {
        if wanted.is_empty() {
            break;
        }
        ensure!(u32_at(bytes, at)? == CENTRAL, "zip central directory entry");
        let method = u16_at(bytes, at + 10)?;
        let crc = u32_at(bytes, at + 16)?;
        let mut compressed = u64::from(u32_at(bytes, at + 20)?);
        let mut size = u64::from(u32_at(bytes, at + 24)?);
        let name_len = usize::from(u16_at(bytes, at + 28)?);
        let extra_len = usize::from(u16_at(bytes, at + 30)?);
        let comment_len = usize::from(u16_at(bytes, at + 32)?);
        let mut local = u64::from(u32_at(bytes, at + 42)?);
        let name = bytes
            .get(at + 46..at + 46 + name_len)
            .ok_or_else(|| anyhow!("truncated zip"))?;
        let extra = bytes
            .get(at + 46 + name_len..at + 46 + name_len + extra_len)
            .ok_or_else(|| anyhow!("truncated zip"))?;
        let next = at + 46 + name_len + extra_len + comment_len;
        let name = String::from_utf8_lossy(name).into_owned();
        if !wanted.contains(name.as_str()) {
            at = next;
            continue;
        }
        // Zip64 sizes and offset, in that order, for each field the entry saturated.
        let mut extra_at = 0;
        while extra_at + 4 <= extra.len() {
            let id = u16_at(extra, extra_at)?;
            let len = usize::from(u16_at(extra, extra_at + 2)?);
            if id == 1 {
                let mut field = extra_at + 4;
                for value in [&mut size, &mut compressed, &mut local] {
                    if *value == u64::from(u32::MAX) {
                        *value = u64_at(extra, field)?;
                        field += 8;
                    }
                }
            }
            extra_at += 4 + len;
        }
        ensure!(size <= MAX_EMBEDDED_BYTES, "embedded jar too large");
        let local = usize::try_from(local + shift)?;
        ensure!(u32_at(bytes, local)? == LOCAL, "zip local header");
        let data_at = local
            + 30
            + usize::from(u16_at(bytes, local + 26)?)
            + usize::from(u16_at(bytes, local + 28)?);
        let data = bytes
            .get(data_at..data_at + usize::try_from(compressed)?)
            .ok_or_else(|| anyhow!("truncated zip"))?;
        let content = match method {
            0 => data.to_vec(),
            8 => {
                let mut out = Vec::with_capacity(usize::try_from(size)?);
                flate2::read::DeflateDecoder::new(data)
                    .take(size + 1)
                    .read_to_end(&mut out)?;
                out
            }
            other => bail!("zip compression method {other}"),
        };
        ensure!(content.len() as u64 == size, "zip entry size");
        let mut check = flate2::Crc::new();
        check.update(&content);
        ensure!(check.sum() == crc, "zip entry CRC");
        wanted.remove(name.as_str());
        found.insert(name, content);
        at = next;
    }
    Ok(found)
}

#[cfg(test)]
#[path = "java_driver_tests.rs"]
mod tests;
