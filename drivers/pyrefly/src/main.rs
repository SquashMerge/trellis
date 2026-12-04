//! Trellis's resident Pyrefly driver (#1508). Trellis releases it per target, pins its SHA-256,
//! and runs it as a resident server in the server's private worktree, with the batch row's
//! environment and the batch row's `pyrefly check` arguments (without `--report-scip`) after
//! `--`. It keeps Pyrefly's `State` warm and emits SCIP for every document (a full emission,
//! equal to `pyrefly check --report-scip`) or for the documents Pyrefly re-solves (a closed
//! delta under #1416, whose dependents are Pyrefly's own re-solved set).
//!
//! Protocol (#1417's, one NDJSON request at a time on stdin, one reply on stdout; stdout
//! carries only protocol lines, everything else goes to stderr):
//! - `ready`, once the arguments parse: `{driverSha256, pyrefly}`.
//! - `full`: drop the state, resolve the configuration and the files again, and check every
//!   file in a fresh `State` (a full emission is a fresh state: Pyrefly re-solves nothing whose
//!   text is unchanged, #1507 C4).
//! - `delta`: move from `from` to `revision`, re-solving what the step's `changed` documents
//!   invalidate, and emit every document re-solved since `base`. It answers `reload` instead,
//!   applying nothing, when the step changes what a check reads only at its start (`reload.rs`)
//!   or adds or deletes a document (version 1).
//! - `cancel` (`{op: "cancel", id}`): cancel request `id`, running or not yet started; it
//!   answers `cancelled`. A cancelled delta's step stays pending and the next request applies it.
//!
//! Every `done` reply echoes the SHA-256 of the text Pyrefly analysed for every document it
//! emitted and every changed document, so Trellis can check it against the captured revision.
//! End of input exits 0; a malformed request or an internal failure answers `error` and exits 2.

mod reload;
mod stream;

use anyhow::{Context, Result, anyhow, bail};
use clap::Parser as _;
use pyrefly::commands::check::{FullCheckArgs, Handles};
use pyrefly::report::scip::{Package, ScipWriter};
use pyrefly::state::require::Require;
use pyrefly::state::state::State;
use pyrefly_build::handle::Handle;
use pyrefly_python::module_name::{ModuleName, ModuleNameWithKind};
use pyrefly_util::events::CategorizedEvents;
use pyrefly_util::task_heap::CancellationHandle;
use pyrefly_util::thread_pool::ThreadCount;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::File;
use std::io::{BufRead, Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

#[global_allocator]
static ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

const PROTOCOL: u64 = 1;
const MAX_LINE: usize = 1024 * 1024;
/// Revisions whose re-solved sets the driver keeps, as #1417's and #1419's drivers do.
const MAX_HISTORY: usize = 64;

/// The protocol's stdout, kept apart from fd 1, which is pointed at stderr so that nothing
/// Pyrefly prints can reach the protocol.
static PROTOCOL_OUT: OnceLock<Mutex<File>> = OnceLock::new();

fn send(reply: Value) {
    let mut line = serde_json::to_vec(&reply).expect("reply");
    line.push(b'\n');
    let out = PROTOCOL_OUT.get().expect("protocol output");
    let mut out = out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if out.write_all(&line).and_then(|()| out.flush()).is_err() {
        std::process::exit(0);
    }
}

fn fail(id: Option<&str>, code: &str, message: &str) -> ! {
    let message: String = message.chars().take(4096).collect();
    send(json!({"v": PROTOCOL, "id": id, "type": "error", "code": code, "message": message}));
    std::process::exit(2);
}

/// The SCIP project name and version flags, which `pyrefly check` accepts only with
/// `--report-scip`: the driver takes them out of the check arguments and passes them to the
/// SCIP writer as the CLI does.
const PROJECT_NAME: &str = "--report-scip-project-name";
const PROJECT_VERSION: &str = "--report-scip-project-version";

/// The driver's own arguments, and the check arguments after `--`.
struct Arguments {
    driver_sha256: String,
    check: FullCheckArgs,
    project_name: Option<String>,
    project_version: Option<String>,
}

fn arguments(args: &[String]) -> Result<Arguments> {
    let separator = args
        .iter()
        .position(|arg| arg == "--")
        .ok_or_else(|| anyhow!("usage: --driver-sha256 <hex> -- <pyrefly check arguments>"))?;
    let own = &args[..separator];
    let driver_sha256 = own
        .iter()
        .position(|arg| arg == "--driver-sha256")
        .and_then(|at| own.get(at + 1))
        .cloned()
        .ok_or_else(|| anyhow!("--driver-sha256 is required"))?;
    let mut check = vec!["check".to_owned()];
    let mut project_name = None;
    let mut project_version = None;
    let mut rest = args[separator + 1..].iter();
    while let Some(arg) = rest.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        let slot = match flag {
            PROJECT_NAME => &mut project_name,
            PROJECT_VERSION => &mut project_version,
            "--report-scip" => bail!("--report-scip belongs to the driver"),
            _ => {
                check.push(arg.clone());
                continue;
            }
        };
        let value = match inline {
            Some(value) => value,
            None => rest
                .next()
                .cloned()
                .ok_or_else(|| anyhow!("{flag} needs a value"))?,
        };
        *slot = Some(value);
    }
    let check = FullCheckArgs::try_parse_from(&check).context("parse the check arguments")?;
    check.config_override.validate()?;
    Ok(Arguments {
        driver_sha256,
        check,
        project_name,
        project_version,
    })
}

fn main() {
    // SAFETY: plain descriptor duplication before any other thread exists.
    let protocol = unsafe {
        let fd = libc::dup(1);
        if fd < 0 || libc::dup2(2, 1) < 0 {
            let _ = writeln!(
                std::io::stderr(),
                "driver: cannot separate the protocol output"
            );
            std::process::exit(2);
        }
        File::from_raw_fd(fd)
    };
    let _ = PROTOCOL_OUT.set(Mutex::new(protocol));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arguments = match arguments(&args) {
        Ok(arguments) => arguments,
        Err(error) => fail(None, "usage", &format!("{error:#}")),
    };
    let root = match std::env::current_dir() {
        Ok(root) => root,
        Err(error) => fail(None, "load", &format!("{error:#}")),
    };
    send(json!({
        "v": PROTOCOL,
        "type": "ready",
        "driverSha256": arguments.driver_sha256,
        "pyrefly": pyrefly::VERSION,
    }));
    let cancels = Arc::new(Cancels::default());
    let (sender, receiver) = mpsc::channel();
    {
        let cancels = cancels.clone();
        std::thread::spawn(move || read_requests(sender, &cancels));
    }
    let mut driver = Driver {
        arguments,
        root,
        state: None,
        cancels,
    };
    loop {
        match receiver.recv() {
            Ok(Message::Request(line)) => driver.handle(&line),
            Ok(Message::Bad(reason)) => fail(None, "request", &reason),
            Ok(Message::End) | Err(_) => std::process::exit(0),
        }
    }
}

enum Message {
    Request(String),
    Bad(String),
    End,
}

/// Cancels by request id. The reader thread records each one, and cancels the running
/// transaction when it is that request's; the main thread looks before a request starts, once it
/// has installed its transaction's handle, and after the run. So a cancel that arrives before
/// its request has started is not lost (#1507: the cancel must name the request).
#[derive(Default)]
struct Cancels {
    inner: Mutex<CancelState>,
}

#[derive(Default)]
struct CancelState {
    /// The request ids whose cancel has arrived, newest last (a few are kept).
    requested: VecDeque<String>,
    /// The request in flight and its transaction's cancellation handle, once installed.
    running: Option<(String, Option<CancellationHandle>)>,
}

impl Cancels {
    fn lock(&self) -> std::sync::MutexGuard<'_, CancelState> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn cancel(&self, id: &str) {
        let mut state = self.lock();
        state.requested.push_back(id.to_owned());
        while state.requested.len() > 16 {
            state.requested.pop_front();
        }
        if let Some((running, Some(handle))) = &state.running
            && running == id
        {
            handle.cancel();
        }
    }

    /// Start request `id`; whether it is cancelled already.
    fn start(&self, id: &str) -> bool {
        let mut state = self.lock();
        state.running = Some((id.to_owned(), None));
        state.requested.iter().any(|requested| requested == id)
    }

    /// Install the running transaction's handle, cancelling it at once if its cancel arrived.
    fn install(&self, handle: CancellationHandle) {
        let mut state = self.lock();
        let Some((id, slot)) = &mut state.running else {
            return;
        };
        let id = id.clone();
        *slot = Some(handle.clone());
        if state.requested.iter().any(|requested| *requested == id) {
            handle.cancel();
        }
    }

    /// End the running request; whether it was cancelled.
    fn finish(&self) -> bool {
        let mut state = self.lock();
        let Some((id, _)) = state.running.take() else {
            return false;
        };
        state.requested.iter().any(|requested| *requested == id)
    }
}

/// Read protocol lines from stdin. A cancel is applied at once, so it reaches a running
/// transaction; every other line goes to the main thread.
fn read_requests(sender: mpsc::Sender<Message>, cancels: &Cancels) {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    loop {
        let mut line = Vec::new();
        let read = (&mut input)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line);
        let message = match read {
            Ok(0) | Err(_) => Message::End,
            Ok(_) if line.last() != Some(&b'\n') => {
                if line.len() > MAX_LINE {
                    Message::Bad("request line over 1 MiB".to_owned())
                } else {
                    Message::End
                }
            }
            Ok(_) => {
                line.pop();
                match String::from_utf8(line) {
                    Err(_) => Message::Bad("request is not UTF-8".to_owned()),
                    Ok(text) if text.trim().is_empty() => continue,
                    Ok(text) => match serde_json::from_str::<Value>(&text) {
                        Ok(value) if value["op"] == "cancel" => match value["id"].as_str() {
                            Some(id) => {
                                cancels.cancel(id);
                                continue;
                            }
                            None => Message::Bad("invalid cancel".to_owned()),
                        },
                        _ => Message::Request(text),
                    },
                }
            }
        };
        let end = matches!(message, Message::End | Message::Bad(_));
        if sender.send(message).is_err() || end {
            return;
        }
    }
}

/// One parsed request.
struct Request {
    id: String,
    op: Op,
    revision: String,
    project_root: String,
    output: String,
    changed: Vec<String>,
    added: Vec<String>,
    deleted: Vec<String>,
    /// The step's documents of other languages: changed, added or deleted.
    others: Vec<String>,
    from: Option<String>,
    base: Option<String>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Op {
    Full,
    Delta,
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| !text.is_empty() && text.len() <= 4096)
        .map(str::to_owned)
}

fn relative_paths(value: &Value) -> Option<Vec<String>> {
    let items = value.as_array()?;
    items
        .iter()
        .map(|item| {
            let path = item.as_str()?;
            let valid = !path.is_empty()
                && !path.starts_with('/')
                && !path.split('/').any(|part| part == ".." || part.is_empty());
            valid.then(|| path.to_owned())
        })
        .collect()
}

fn output_name(value: &Value) -> Option<String> {
    let output = value.as_str()?;
    let name = output.strip_prefix("out/")?.strip_suffix(".scip")?;
    let valid = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    valid.then(|| output.to_owned())
}

fn parse(line: &str) -> Option<Request> {
    let value: Value = serde_json::from_str(line).ok()?;
    if value["v"] != PROTOCOL {
        return None;
    }
    let op = match value["op"].as_str()? {
        "full" => Op::Full,
        "delta" => Op::Delta,
        _ => return None,
    };
    let request = Request {
        id: text(&value["id"])?,
        op,
        revision: text(&value["revision"])?,
        project_root: text(&value["projectRoot"])?,
        output: output_name(&value["output"])?,
        changed: relative_paths(&value["changed"])?,
        added: relative_paths(&value["added"])?,
        deleted: relative_paths(&value["deleted"])?,
        others: match &value["others"] {
            Value::Null => Vec::new(),
            others => relative_paths(others)?,
        },
        from: text(&value["from"]),
        base: text(&value["base"]),
    };
    if op == Op::Delta && (request.from.is_none() || request.base.is_none()) {
        return None;
    }
    Some(request)
}

/// A document Pyrefly emitted: its `Document` bytes (`None` when the writer made none) and
/// the SHA-256 of the text it analysed.
#[derive(Clone)]
struct Output {
    document: Option<Vec<u8>>,
    sha256: String,
}

/// The warm state since the last full emission.
struct Warm {
    state: State,
    /// The checked files, as the last full emission resolved them.
    handles: Handles,
    /// The revision the driver is at.
    revision: String,
    /// Revision X -> the documents re-solved from X to `revision` (at most [`MAX_HISTORY`]).
    history: VecDeque<(String, BTreeSet<String>)>,
    /// Every document re-solved since the last full emission, at its latest emission.
    outputs: BTreeMap<String, Output>,
    /// The step of a cancelled delta, applied with the next request.
    pending: Vec<PathBuf>,
    /// The loaded configs and the files they extend, and the site-packages directories.
    configs: Vec<PathBuf>,
    site_packages: Vec<PathBuf>,
    typeshed_versions: Option<PathBuf>,
    /// [`reload::fingerprint`] as the last full emission saw it.
    fingerprint: String,
    /// The number of documents of the last full emission.
    documents: usize,
}

/// What one transaction produced.
struct Ran {
    /// The writer's stream.
    bytes: Vec<u8>,
    /// Every re-solved document's path and analysed-text hash.
    solved: BTreeMap<String, String>,
    /// The analysed-text hash of each changed document that was not re-solved.
    echoed: BTreeMap<String, String>,
}

/// What the solutions hook saw: every solved document's path and analysed-text hash, and the
/// first document the SCIP writer failed on.
#[derive(Default)]
struct Solved {
    paths: BTreeMap<PathBuf, String>,
    failed: Option<String>,
}

impl Solved {
    fn record(&mut self, path: &Path, sha256: String, written: Result<()>) {
        match written {
            Ok(()) => {
                self.paths.insert(path.to_path_buf(), sha256);
            }
            Err(error) => {
                self.failed.get_or_insert_with(|| {
                    format!("SCIP document of {}: {error:#}", path.display())
                });
            }
        }
    }
}

/// The `fault-injection` build's writer fault: a module whose text holds the marker fails, so
/// the driver's tests can show that a writer error fails the use. Always false otherwise.
fn write_fault(contents: &str) -> bool {
    cfg!(feature = "fault-injection") && contents.contains("TRELLIS_DRIVER_WRITE_FAULT")
}

struct Driver {
    arguments: Arguments,
    root: PathBuf,
    state: Option<Warm>,
    cancels: Arc<Cancels>,
}

fn sha256(bytes: &[u8]) -> String {
    reload::hex(&Sha256::digest(bytes))
}

impl Driver {
    fn absolute(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    fn relative(&self, path: &Path) -> Option<String> {
        Some(path.strip_prefix(&self.root).ok()?.to_str()?.to_owned())
    }

    fn handle(&mut self, line: &str) {
        let Some(request) = parse(line) else {
            fail(None, "request", "invalid request");
        };
        if self.cancels.start(&request.id) {
            self.cancels.finish();
            self.cancelled(&request);
            return;
        }
        let result = match request.op {
            Op::Full => self.full(&request, None),
            Op::Delta => self.delta(&request),
        };
        self.cancels.finish();
        if let Err(error) = result {
            fail(Some(&request.id), "internal", &format!("{error:#}"));
        }
    }

    /// The reply to a request cancelled before it started. A delta the driver could have run
    /// warm leaves it at the request's revision with the step pending, as a delta cancelled
    /// mid-run does; anything else leaves it with no emission, so the next use is full.
    fn cancelled(&mut self, request: &Request) {
        let warm_step = request.op == Op::Delta
            && self.state.as_ref().is_some_and(|warm| {
                Some(&warm.revision) == request.from.as_ref()
                    && self.reload_reason(warm, request).is_none()
            });
        let revision = if warm_step {
            let pending: Vec<PathBuf> = request.changed.iter().map(|p| self.absolute(p)).collect();
            let warm = self.state.as_mut().expect("checked above");
            warm.pending.extend(pending);
            Self::advance(warm, &request.revision, &BTreeSet::new());
            Value::from(request.revision.clone())
        } else {
            self.state = None;
            Value::Null
        };
        send(json!({"v": PROTOCOL, "id": request.id, "type": "cancelled", "revision": revision}));
    }

    /// Move `warm` to `revision`: every revision it knows has `solved` re-solved since.
    fn advance(warm: &mut Warm, revision: &str, solved: &BTreeSet<String>) {
        for (_, affected) in warm.history.iter_mut() {
            affected.extend(solved.iter().cloned());
        }
        warm.history.retain(|(known, _)| known != revision);
        warm.history
            .push_back((revision.to_owned(), BTreeSet::new()));
        while warm.history.len() > MAX_HISTORY {
            warm.history.pop_front();
        }
        warm.revision = revision.to_owned();
    }

    /// Run one transaction on `state` over `handles`, with `modified` invalidated, the SCIP
    /// writer attached, and commit it unless request `id` was cancelled (`None`).
    fn transaction(
        &self,
        state: &State,
        handles: &Handles,
        modified: &[PathBuf],
    ) -> Result<Option<Ran>> {
        let mut transaction = state.new_committable_transaction(Require::Exports, None);
        if !modified.is_empty() {
            let events = CategorizedEvents {
                modified: modified.to_vec(),
                ..Default::default()
            };
            transaction.as_mut().invalidate_events(&events);
        }
        let (loaded, reloaded, _) = handles.all(state.config_finder());
        transaction.as_mut().invalidate_find_for_configs(reloaded);
        let project = Package::project(
            &self.root,
            self.arguments.project_name.clone(),
            self.arguments.project_version.clone(),
        )?;
        let writer = Arc::new(ScipWriter::new(
            Vec::<u8>::new(),
            &loaded,
            &self.root,
            project,
            pyrefly::VERSION,
        )?);
        // The writer's own hook (`ScipWriter::start`), which also records each re-solved
        // document and the hash of the text it was solved from.
        let solved: Arc<Mutex<Solved>> = Default::default();
        {
            let hook = writer.clone();
            let solved = solved.clone();
            let t = transaction.as_mut();
            t.set_solutions_hook(Some(Box::new(move |handle: &Handle, t| {
                let module = t.get_module_info(handle);
                let written = match &module {
                    Some(module) if write_fault(module.contents()) => {
                        Err(anyhow!("injected writer fault"))
                    }
                    _ => hook.write_document(t, handle),
                };
                let sha = module
                    .map(|module| sha256(module.contents().as_bytes()))
                    .unwrap_or_default();
                solved
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .record(handle.path().as_path(), sha, written);
            })));
            t.set_evict_answers_after_scip_hook(true);
            self.cancels.install(t.get_cancellation_handle());
        }
        transaction.as_mut().run(&loaded, Require::Everything, None);
        if transaction
            .as_mut()
            .get_cancellation_handle()
            .is_cancelled()
            || self.is_cancelled_now()
        {
            transaction.as_mut().set_solutions_hook(None);
            return Ok(None);
        }
        // A document the writer could not write fails the use, uncommitted: Trellis then runs the
        // batch command, rather than taking a missing document for one with no output.
        let failed = solved
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .failed
            .take();
        if let Some(failed) = failed {
            transaction.as_mut().set_solutions_hook(None);
            bail!("{failed}");
        }
        let loaded_paths: BTreeSet<&Path> = loaded
            .iter()
            .map(|handle| handle.path().as_path())
            .collect();
        let mut echoed = BTreeMap::new();
        for path in modified {
            if let Some(handle) = loaded.iter().find(|handle| handle.path().as_path() == path)
                && let Some(module) = transaction.as_mut().get_module_info(handle)
                && let Some(relative) = self.relative(path)
            {
                echoed.insert(relative, sha256(module.contents().as_bytes()));
            }
        }
        let bytes = writer.finish(transaction.as_mut())?;
        // As `IncrementalCheckCommand::check` does: the writer's queries after the run queue
        // follow-up steps, which a commit refuses.
        transaction.as_mut().discard_queued_steps();
        state.commit_transaction(transaction, None);
        let solved = Arc::try_unwrap(solved)
            .map_err(|_| anyhow!("the solutions hook outlived its transaction"))?
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .paths;
        let solved = solved
            .into_iter()
            .filter(|(path, _)| loaded_paths.contains(path.as_path()))
            .filter_map(|(path, sha)| Some((self.relative(&path)?, sha)))
            .collect();
        Ok(Some(Ran {
            bytes,
            solved,
            echoed,
        }))
    }

    /// Whether the running request's cancel has arrived (a cancel after the run ended wins too,
    /// as with #1419's driver: the reply is then `cancelled`, as asked).
    fn is_cancelled_now(&self) -> bool {
        let state = self.cancels.lock();
        state
            .running
            .as_ref()
            .is_some_and(|(id, _)| state.requested.iter().any(|requested| requested == id))
    }

    fn write_output(&self, request: &Request, bytes: &[u8]) -> Result<()> {
        let path = self
            .root
            .parent()
            .ok_or_else(|| anyhow!("the worktree has no parent"))?
            .join(&request.output);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("create {}", request.output))?;
        file.write_all(bytes).context("write the index")
    }

    /// A full emission at `request.revision` in a fresh state, asked for or escalated for
    /// `reason`.
    fn full(&mut self, request: &Request, reason: Option<&str>) -> Result<()> {
        // The old state goes first, so a full emission does not hold two.
        self.state = None;
        let (files, finder, _) = self
            .arguments
            .check
            .files
            .clone()
            .resolve(self.arguments.check.config_override.clone(), None)?;
        let expanded = finder.checkpoint(files.files_iter())?;
        let handles = Handles::new(expanded);
        let threads = ThreadCount::default();
        let state = State::new(finder, threads);
        // As the CLI does: a config that asks for another Pyrefly version stops the check.
        let errors = state.config_finder().errors();
        if errors.iter().any(|error| error.is_version_mismatch()) {
            bail!("a config requires another Pyrefly version");
        }
        state.config_finder().add_errors(errors);
        let (loaded, _, _) = handles.all(state.config_finder());
        let (configs, site_packages, typeshed_versions) = self.inputs(&state, &loaded);
        let fingerprint = reload::fingerprint(&site_packages, typeshed_versions.as_deref());
        let Some(ran) = self.transaction(&state, &handles, &[])? else {
            send(json!({"v": PROTOCOL, "id": request.id, "type": "cancelled", "revision": null}));
            return Ok(());
        };
        let parts = stream::split(&ran.bytes)?;
        if parts.documents.is_empty() {
            bail!("no files got indexed");
        }
        let emitted: Vec<&str> = parts
            .documents
            .iter()
            .map(|(path, _)| path.as_str())
            .collect();
        let metadata = stream::metadata(&request.project_root, pyrefly::VERSION)?;
        self.write_output(
            request,
            &stream::join(
                &metadata,
                parts
                    .documents
                    .iter()
                    .map(|(_, document)| document.as_slice()),
                &parts.tail,
            ),
        )?;
        let documents: Vec<Value> = ran
            .solved
            .iter()
            .map(|(path, sha)| json!({"path": path, "sha256": sha}))
            .collect();
        let mut reply = json!({
            "v": PROTOCOL,
            "id": request.id,
            "type": "done",
            "mode": "full",
            "pyrefly": pyrefly::VERSION,
            "emitted": emitted,
            "documents": documents,
        });
        if let Some(reason) = reason {
            reply["reason"] = json!(reason);
        }
        self.state = Some(Warm {
            state,
            handles,
            revision: request.revision.clone(),
            history: VecDeque::from([(request.revision.clone(), BTreeSet::new())]),
            outputs: BTreeMap::new(),
            pending: Vec::new(),
            configs,
            site_packages,
            typeshed_versions,
            fingerprint,
            documents: emitted.len(),
        });
        send(reply);
        Ok(())
    }

    /// The loaded configs and the files they extend (`IncrementalChecker::config_paths`), the
    /// site-packages directories, and a custom typeshed's `VERSIONS`.
    fn inputs(
        &self,
        state: &State,
        loaded: &[Handle],
    ) -> (Vec<PathBuf>, Vec<PathBuf>, Option<PathBuf>) {
        let mut configs = BTreeSet::new();
        let mut site = BTreeSet::new();
        let mut versions = None;
        for handle in loaded {
            let config = state.config_finder().python_file(
                ModuleNameWithKind::guaranteed(ModuleName::unknown()),
                handle.path(),
            );
            if let Some(file) = config.source.file() {
                configs.insert(file.to_path_buf());
            }
            configs.extend(config.extended_config_paths.iter().cloned());
            site.extend(config.site_package_path().cloned());
            if let Some(stdlib) = config.typeshed_stdlib_path() {
                versions.get_or_insert(stdlib.join("VERSIONS"));
            }
        }
        (
            configs.into_iter().collect(),
            site.into_iter().collect(),
            versions,
        )
    }

    fn delta(&mut self, request: &Request) -> Result<()> {
        let from = request.from.as_deref().unwrap_or_default();
        let Some(warm) = self.state.as_ref().filter(|warm| warm.revision == from) else {
            let revision = self.state.as_ref().map(|warm| warm.revision.clone());
            send(
                json!({"v": PROTOCOL, "id": request.id, "type": "stateMismatch", "revision": revision}),
            );
            return Ok(());
        };
        if let Some(reason) = self.reload_reason(warm, request) {
            send(json!({"v": PROTOCOL, "id": request.id, "type": "reload", "reason": reason}));
            return Ok(());
        }
        let mut modified = warm.pending.clone();
        modified.extend(request.changed.iter().map(|path| self.absolute(path)));
        modified.sort();
        modified.dedup();
        let warm = self.state.as_ref().expect("checked above");
        let Some(ran) = self.transaction(&warm.state, &warm.handles, &modified)? else {
            // Dropped uncommitted: the step stays pending, and the driver is at `revision`.
            let warm = self.state.as_mut().expect("checked above");
            warm.pending = modified;
            Self::advance(warm, &request.revision, &BTreeSet::new());
            send(
                json!({"v": PROTOCOL, "id": request.id, "type": "cancelled", "revision": request.revision}),
            );
            return Ok(());
        };
        let parts = stream::split(&ran.bytes)?;
        let mut documents: BTreeMap<String, Vec<u8>> = parts.documents.into_iter().collect();
        let warm = self.state.as_mut().expect("checked above");
        warm.pending.clear();
        let solved: BTreeSet<String> = ran.solved.keys().cloned().collect();
        for (path, sha) in &ran.solved {
            warm.outputs.insert(
                path.clone(),
                Output {
                    document: documents.remove(path),
                    sha256: sha.clone(),
                },
            );
        }
        Self::advance(warm, &request.revision, &solved);
        let base = request.base.as_deref().unwrap_or_default();
        let Some(affected) = warm
            .history
            .iter()
            .find(|(revision, _)| revision == base)
            .map(|(_, affected)| affected.clone())
        else {
            return self.full(request, Some("unknown base"));
        };
        if affected.is_empty() {
            return self.full(request, Some("empty delta"));
        }
        if affected.len() >= warm.documents {
            return self.full(request, Some("everything affected"));
        }
        let mut emitted = Vec::new();
        let mut written: Vec<&[u8]> = Vec::new();
        let mut echo: BTreeMap<String, String> = ran.echoed.clone();
        for path in &affected {
            let output = warm
                .outputs
                .get(path)
                .ok_or_else(|| anyhow!("no output for re-solved {path}"))?;
            echo.insert(path.clone(), output.sha256.clone());
            if let Some(document) = &output.document {
                emitted.push(path.clone());
                written.push(document);
            }
        }
        if written.is_empty() {
            return self.full(request, Some("empty delta"));
        }
        let metadata = stream::metadata(&request.project_root, pyrefly::VERSION)?;
        let bytes = stream::join(&metadata, written, &[]);
        self.write_output(request, &bytes)?;
        let documents: Vec<Value> = echo
            .iter()
            .map(|(path, sha)| json!({"path": path, "sha256": sha}))
            .collect();
        send(json!({
            "v": PROTOCOL,
            "id": request.id,
            "type": "done",
            "mode": "delta",
            "pyrefly": pyrefly::VERSION,
            "reemitted": affected,
            "emitted": emitted,
            "documents": documents,
        }));
        Ok(())
    }

    /// Why the step needs a new server: it adds or deletes a document (version 1), or changes
    /// what a check reads only at its start (`reload.rs`), here or outside the worktree.
    fn reload_reason(&self, warm: &Warm, request: &Request) -> Option<String> {
        let paths = request
            .changed
            .iter()
            .chain(&request.added)
            .chain(&request.deleted)
            .chain(&request.others);
        for relative in paths {
            if let Some(reason) =
                reload::reason(&self.absolute(relative), &warm.configs, &warm.site_packages)
            {
                return Some(format!("{reason} ({relative})"));
            }
        }
        if !request.added.is_empty() || !request.deleted.is_empty() {
            return Some("file-set".to_owned());
        }
        let now = reload::fingerprint(&warm.site_packages, warm.typeshed_versions.as_deref());
        (now != warm.fingerprint).then(|| "site-packages".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn the_project_flags_go_to_the_writer_and_the_rest_to_check() {
        let parsed = arguments(&strings(&[
            "--driver-sha256",
            "ab",
            "--",
            "--config",
            "pyproject.toml",
            "--report-scip-project-name",
            "app",
            "--report-scip-project-version=1.2",
            "--skip-interpreter-query",
            "--output-format",
            "omit-errors",
            "--summary=none",
        ]))
        .unwrap();
        assert_eq!(parsed.driver_sha256, "ab");
        assert_eq!(parsed.project_name.as_deref(), Some("app"));
        assert_eq!(parsed.project_version.as_deref(), Some("1.2"));
    }

    #[test]
    fn report_scip_and_a_missing_separator_are_refused() {
        assert!(arguments(&strings(&["--driver-sha256", "ab"])).is_err());
        assert!(arguments(&strings(&["--", "--skip-interpreter-query"])).is_err());
        assert!(
            arguments(&strings(&[
                "--driver-sha256",
                "ab",
                "--",
                "--report-scip",
                "x.scip"
            ]))
            .is_err()
        );
        assert!(arguments(&strings(&["--driver-sha256", "ab", "--", "--no-such-flag"])).is_err());
    }

    #[test]
    fn requests_are_validated() {
        let full = r#"{"v":1,"id":"a","op":"full","revision":"r1","projectRoot":"file:///w","output":"out/a.scip","changed":[],"added":[],"deleted":[]}"#;
        assert!(parse(full).is_some_and(|request| request.op == Op::Full));
        let delta = r#"{"v":1,"id":"b","op":"delta","revision":"r2","from":"r1","base":"r1","projectRoot":"file:///w","output":"out/b.scip","changed":["a.py"],"added":[],"deleted":[],"others":["README.md"]}"#;
        let request = parse(delta).unwrap();
        assert_eq!(request.changed, ["a.py"]);
        assert_eq!(request.others, ["README.md"]);
        for bad in [
            full.replace("out/a.scip", "../a.scip"),
            full.replace(r#""changed":[]"#, r#""changed":["../x.py"]"#),
            full.replace(r#""changed":[]"#, r#""changed":["/x.py"]"#),
            full.replace(r#""v":1"#, r#""v":2"#),
            delta.replace(r#""base":"r1","#, ""),
        ] {
            assert!(parse(&bad).is_none(), "{bad}");
        }
    }

    /// A writer error is kept, not taken for a document with no output (#1521 review).
    #[test]
    fn a_writer_error_is_recorded_and_its_document_is_not_solved() {
        let mut solved = Solved::default();
        solved.record(Path::new("/w/a.py"), "aa".into(), Ok(()));
        solved.record(Path::new("/w/b.py"), "bb".into(), Err(anyhow!("boom")));
        solved.record(Path::new("/w/c.py"), "cc".into(), Err(anyhow!("later")));
        assert_eq!(
            solved.paths.keys().collect::<Vec<_>>(),
            [Path::new("/w/a.py")]
        );
        assert_eq!(
            solved.failed.as_deref(),
            Some("SCIP document of /w/b.py: boom")
        );
    }

    #[test]
    fn a_cancel_that_arrives_first_cancels_its_request_only() {
        let cancels = Cancels::default();
        cancels.cancel("a");
        assert!(cancels.start("a"));
        assert!(cancels.finish());
        assert!(!cancels.start("b"));
        let handle = CancellationHandle::default();
        cancels.install(handle.clone());
        assert!(!handle.is_cancelled());
        cancels.cancel("b");
        assert!(handle.is_cancelled());
        assert!(cancels.finish());
        // A cancel of a finished request touches nothing after it.
        cancels.cancel("c");
        assert!(!cancels.start("d"));
        let handle = CancellationHandle::default();
        cancels.install(handle.clone());
        assert!(!handle.is_cancelled());
        assert!(!cancels.finish());
    }
}
