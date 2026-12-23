//! Trellis's resident rust-analyzer driver (#1419). Trellis releases it per target, pins its
//! SHA-256, and runs it as a resident server under `rustup run <pinned toolchain>` in the
//! server's private worktree, with the batch row's environment. It loads the workspace as
//! `rust-analyzer scip .` does, keeps the analysis warm, and emits SCIP for every document (a
//! full emission, byte-identical to the CLI's) or for the documents a body-only step can change
//! (a closed delta under #1416).
//!
//! Protocol (as #1417's, one NDJSON request at a time on stdin, one reply on stdout; stdout
//! carries only protocol lines, everything else goes to stderr):
//! - `ready`, once the workspace is loaded: `{driverSha256, rustAnalyzer}`.
//! - `full`: apply the step's `changed`, `added` and `deleted` documents, then emit every
//!   document as the CLI does.
//! - `delta`: move from `from` to `revision` and emit the documents changed since `base`, or
//!   escalate to a full emission when the dependents rule cannot bound the step.
//! - `cancel` (`{op: "cancel", id}`): stop the request in flight; it answers `cancelled`.
//! - `reload`: the answer to a request whose step changes an input of a build script or a
//!   proc macro (a build script's or proc-macro crate's source, a path a build script names with
//!   `rerun-if-changed`, any file of a package whose build script names none, or any file of a
//!   proc-macro package or its local dependencies). The driver applies nothing; Trellis starts a
//!   new server, which runs the build scripts and builds the proc macros again, as the CLI would.
//!
//! Every `done` reply echoes the SHA-256 of the text of every document it emitted, and of every
//! other document it analysed, so Trellis can check it against the captured revision. End of input exits 0; a malformed request or an internal
//! failure answers `error` and exits 2.
//!
//! Protocol 2 (#1690): every `full` and `delta` request also names `expansions`,
//! `out/<name>.rax.json`, where the driver writes the expansion sidecar (`extend.rs`) for exactly
//! the documents it emitted. `ready` announces the sidecar format (`expansions: 1`), and `done`
//! gives the sidecar's byte length and SHA-256 (`expansions: {bytes, sha256}`).

mod emit;
mod extend;
mod shape;

use anyhow::{Context, Result, anyhow, bail};
use ide::{AnalysisHost, Edition};
use load_cargo::{LoadCargoConfig, ProcMacroServerChoice, ProjectFolders, SourceRootConfig};
use project_model::{ProjectManifest, ProjectWorkspace, ProjectWorkspaceKind, TargetKind};
use rust_analyzer::config::{Config, ConfigChange};
use rustc_hash::{FxHashMap, FxHashSet};
use scip::types as scip_types;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, VecDeque};
use std::fs::File;
use std::io::{BufRead, Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use syntax::{AstNode, ast};
use vfs::{AbsPathBuf, FileId, VfsPath};

/// The toolchain's rust-analyzer version, as `rust-analyzer --version` prints it and the CLI
/// writes it into its SCIP metadata. The toolchain's own binary is asked once, at load: the
/// string differs between targets of the same release (its commit hash is abbreviated
/// differently on macOS and Linux), and a full emission must equal that target's CLI.
static RUST_ANALYZER: OnceLock<String> = OnceLock::new();

pub fn rust_analyzer_version() -> &'static str {
    RUST_ANALYZER.get().map(String::as_str).unwrap_or_default()
}

/// `rust-analyzer --version` of the toolchain `rustup run` put first on `PATH`.
fn toolchain_rust_analyzer() -> Result<String> {
    let output = std::process::Command::new("rust-analyzer")
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit())
        .output()
        .context("run the toolchain's rust-analyzer --version")?;
    if !output.status.success() {
        bail!("the toolchain's rust-analyzer --version failed");
    }
    let text = String::from_utf8(output.stdout).context("rust-analyzer --version is not UTF-8")?;
    let version = text
        .trim()
        .strip_prefix("rust-analyzer ")
        .filter(|version| !version.is_empty() && version.len() <= 128)
        .ok_or_else(|| anyhow!("unexpected rust-analyzer --version: {}", text.trim()))?;
    Ok(version.to_owned())
}
const PROTOCOL: u64 = 2;
const MAX_LINE: usize = 1024 * 1024;
/// Revisions whose step sets the driver keeps, as #1417's driver does.
const MAX_HISTORY: usize = 64;
/// How deep a changed body's macro calls are expanded before the step escalates.
const MAX_EXPANSION_DEPTH: usize = 16;
const MAX_EXPANSIONS: usize = 4096;

/// The protocol's stdout, kept apart from fd 1, which is pointed at stderr so that nothing
/// rust-analyzer prints can reach the protocol.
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

fn main() {
    // SAFETY: plain descriptor duplication before any other thread exists.
    let protocol = unsafe {
        let fd = libc::dup(1);
        if fd < 0 || libc::dup2(2, 1) < 0 {
            eprintln!("driver: cannot separate the protocol output");
            std::process::exit(2);
        }
        File::from_raw_fd(fd)
    };
    let _ = PROTOCOL_OUT.set(Mutex::new(protocol));
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|at| args.get(at + 1).cloned())
    };
    let Some(driver_sha256) = arg("--driver-sha256") else {
        fail(None, "usage", "--driver-sha256 is required");
    };
    match toolchain_rust_analyzer() {
        Ok(version) => {
            let _ = RUST_ANALYZER.set(version);
        }
        Err(error) => fail(None, "load", &format!("{error:#}")),
    }
    let mut driver = match Driver::load(arg("--config-path")) {
        Ok(driver) => driver,
        Err(error) => fail(None, "load", &format!("{error:#}")),
    };
    send(json!({
        "v": PROTOCOL,
        "type": "ready",
        "driverSha256": driver_sha256,
        "rustAnalyzer": rust_analyzer_version(),
        "expansions": extend::FORMAT,
    }));
    let (sender, receiver) = mpsc::channel();
    let reader = sender.clone();
    std::thread::spawn(move || read_requests(reader));
    loop {
        match receiver.recv() {
            Ok(Message::Request(line)) => driver.handle(&line, &receiver, &sender),
            Ok(Message::Cancel(_)) => {} // nothing in flight
            Ok(Message::Done(_)) => fail(None, "internal", "a result with no request"),
            Ok(Message::Bad(reason)) => fail(None, "request", &reason),
            Ok(Message::End) | Err(_) => std::process::exit(0),
        }
    }
}

enum Message {
    Request(String),
    Cancel(String),
    Bad(String),
    End,
    Done(Box<std::thread::Result<Output>>),
}

/// One emission: the SCIP documents, and the sidecar entry of each written one.
struct Output {
    emitted: emit::Emitted,
    expansions: Entries,
}

/// Each document's sidecar entry as its encoded JSON. The object tree is several times larger,
/// and a workspace's entries are kept for as long as the server lives (#1840).
type Entries = FxHashMap<FileId, Box<str>>;

/// The sidecar entries of `emitted`'s written documents, from the emission's own snapshot.
/// Panics with [`emit::Cancelled`] when the cancel flag is raised between documents.
fn extend_all(job: &emit::Job, db: &ide_db::RootDatabase, emitted: &emit::Emitted) -> Entries {
    let mut out = Entries::default();
    for (file_id, document) in &emitted.documents {
        let Some(document) = document else {
            continue;
        };
        if job.cancel.load(Ordering::SeqCst) {
            std::panic::resume_unwind(Box::new(emit::Cancelled));
        }
        let unwind = |cancelled| -> ! { std::panic::resume_unwind(Box::new(cancelled)) };
        let text = job
            .analysis
            .file_text(*file_id)
            .unwrap_or_else(|c| unwind(c));
        let line_index = job
            .analysis
            .file_line_index(*file_id)
            .unwrap_or_else(|c| unwind(c));
        let entry = extend::document(db, *file_id, &text, &line_index, document, extend::BOUNDS);
        out.insert(*file_id, entry.to_string().into_boxed_str());
    }
    out
}

/// Read protocol lines from stdin. A cancel is passed on at once, so it reaches the main thread
/// while a request is in flight.
fn read_requests(sender: mpsc::Sender<Message>) {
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
                            Some(id) => Message::Cancel(id.to_owned()),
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
    expansions: String,
    changed: Vec<String>,
    added: Vec<String>,
    deleted: Vec<String>,
    /// The step's other (not Rust) documents: changed, added or deleted.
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

/// The sidecar's path: `out/<name>.rax.json`, with the same name rule as the output.
fn expansions_name(value: &Value) -> Option<String> {
    let path = value.as_str()?;
    let name = path.strip_prefix("out/")?.strip_suffix(".rax.json")?;
    output_name(&json!(format!("out/{name}.scip"))).map(|_| path.to_owned())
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
        expansions: expansions_name(&value["expansions"])?,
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

/// The step history and per-document outputs since the last full emission.
struct Emission {
    /// The revision the driver is at.
    revision: String,
    /// Revision X -> the documents changed from X to `revision` (at most [`MAX_HISTORY`]).
    history: VecDeque<(String, FxHashSet<FileId>)>,
    /// The last full emission's document order and the symbols each document added.
    order: Arc<emit::Order>,
    /// Document -> its output at `revision`, for every document emitted since the last full
    /// emission and not changed since (`None`: no occurrence).
    outputs: FxHashMap<FileId, Option<scip_types::Document>>,
    /// Document -> its sidecar entry at `revision`, for every written document in `outputs`.
    expansions: Entries,
}

/// Why a delta step became a full emission.
struct Escalation(String);

struct Driver {
    host: AnalysisHost,
    vfs: vfs::Vfs,
    root: AbsPathBuf,
    load: Vec<vfs::loader::Entry>,
    source_root_config: SourceRootConfig,
    /// The workspace's targets by root file: a document belongs to a delta only through targets
    /// of these kinds.
    targets: FxHashMap<AbsPathBuf, TargetKind>,
    /// What the loaded build scripts and proc macros depend on.
    build_inputs: BuildInputs,
    state: Option<Emission>,
}

/// The inputs of the workspace's build scripts and proc macros, which only a new server
/// (running the build scripts and building the proc macros again) picks up.
#[derive(Default)]
struct BuildInputs {
    /// Every local package's root: Cargo discovers targets there by file name.
    packages: Vec<AbsPathBuf>,
    /// Directories any of whose files is an input.
    dirs: Vec<AbsPathBuf>,
    /// Files or directories a build script names with `rerun-if-changed`.
    paths: Vec<AbsPathBuf>,
}

/// Whether `relative`, a path inside a package root, is where Cargo discovers a target by its
/// name alone: a build script, the library or binary root, or a `src/bin`, `examples`, `tests`
/// or `benches` target. Adding or removing one changes the package's targets, and so the crate
/// graph a server loaded, without a manifest change.
fn discovered_target(relative: &str) -> bool {
    let parts: Vec<&str> = relative.split('/').collect();
    match parts.as_slice() {
        ["build.rs"] | ["src", "main.rs"] | ["src", "lib.rs"] => true,
        ["src", "bin", file] | ["examples", file] | ["tests", file] | ["benches", file] => {
            file.ends_with(".rs")
        }
        ["src", "bin", _, "main.rs"]
        | ["examples", _, "main.rs"]
        | ["tests", _, "main.rs"]
        | ["benches", _, "main.rs"] => true,
        _ => false,
    }
}

impl BuildInputs {
    /// Whether adding or removing `path` adds or removes a target Cargo discovers by name.
    fn discovers(&self, path: &vfs::AbsPath) -> bool {
        self.packages.iter().any(|package| {
            path.strip_prefix(package)
                .is_some_and(|relative| discovered_target(relative.as_str()))
        })
    }

    fn contains(&self, path: &vfs::AbsPath) -> bool {
        self.dirs
            .iter()
            .chain(&self.paths)
            .any(|input| path.starts_with(input))
    }
}

/// The build inputs of `cargo`'s local packages. A build script's are its package's
/// `rerun-if-changed` paths, read from Cargo's build output under the target directory, or its
/// whole package when it names none (Cargo's default), and its local build dependencies. A
/// proc-macro package's are all its files and its local dependencies'.
fn build_inputs(cargo: &project_model::CargoWorkspace, target_dir: &vfs::AbsPath) -> BuildInputs {
    let mut inputs = BuildInputs::default();
    let root = |package: project_model::Package| cargo[package].manifest.parent().to_path_buf();
    // `project_model` does not export its dependency kind; its `Debug` names are `Normal`,
    // `Dev` and `Build`.
    let kind = |dependency: &project_model::PackageDependency| format!("{:?}", dependency.kind);
    let local_closure =
        |start: project_model::Package, kinds: &[&str], inputs: &mut BuildInputs| {
            let mut stack = vec![start];
            let mut seen = FxHashSet::default();
            while let Some(package) = stack.pop() {
                if !seen.insert(package) {
                    continue;
                }
                for dependency in &cargo[package].dependencies {
                    if cargo[dependency.pkg].is_local
                        && (package != start || kinds.contains(&kind(dependency).as_str()))
                        && kind(dependency) != "Dev"
                    {
                        inputs.dirs.push(root(dependency.pkg));
                        stack.push(dependency.pkg);
                    }
                }
            }
        };
    for package in cargo.packages() {
        let data = &cargo[package];
        if !data.is_local {
            continue;
        }
        inputs.packages.push(root(package));
        // Every loaded build-script and proc-macro root is an input, wherever the manifest
        // puts it and whatever its `rerun-if-changed` list says.
        for &target in &data.targets {
            let kind = cargo[target].kind;
            if matches!(
                kind,
                TargetKind::BuildScript
                    | TargetKind::Lib {
                        is_proc_macro: true
                    }
            ) {
                inputs.paths.push(cargo[target].root.clone());
            }
        }
        let kinds: Vec<TargetKind> = data
            .targets
            .iter()
            .map(|&target| cargo[target].kind)
            .collect();
        if kinds.contains(&TargetKind::Lib {
            is_proc_macro: true,
        }) {
            inputs.dirs.push(root(package));
            local_closure(package, &["Normal", "Build"], &mut inputs);
        }
        if kinds.contains(&TargetKind::BuildScript) {
            let declared = rerun_if_changed(target_dir, &data.name, &root(package));
            if declared.is_empty() {
                inputs.dirs.push(root(package));
            }
            inputs.paths.extend(declared);
            local_closure(package, &["Build"], &mut inputs);
        }
    }
    inputs
}

/// The paths `name`'s build script output names with `rerun-if-changed`, from every
/// `<target>/[<triple>/]<profile>/build/<name>-<hash>/output`, resolved against the package root.
fn rerun_if_changed(
    target_dir: &vfs::AbsPath,
    name: &str,
    package_root: &vfs::AbsPath,
) -> Vec<AbsPathBuf> {
    let mut found = Vec::new();
    let mut build_dirs = Vec::new();
    let level = |dir: &std::path::Path| -> Vec<std::path::PathBuf> {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.is_dir())
                    .collect()
            })
            .unwrap_or_default()
    };
    let target: &std::path::Path = target_dir.as_ref();
    for first in level(target) {
        build_dirs.push(first.join("build"));
        for second in level(&first) {
            build_dirs.push(second.join("build"));
        }
    }
    let prefix = format!("{name}-");
    for build in build_dirs {
        for dir in level(&build) {
            let Some(file_name) = dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let is_package = file_name.strip_prefix(&prefix).is_some_and(|hash| {
                hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit())
            });
            if !is_package {
                continue;
            }
            let Ok(output) = std::fs::read_to_string(dir.join("output")) else {
                continue;
            };
            for line in output.lines() {
                let path = line
                    .strip_prefix("cargo::rerun-if-changed=")
                    .or_else(|| line.strip_prefix("cargo:rerun-if-changed="));
                if let Some(path) = path {
                    let path = std::path::Path::new(path);
                    let absolute = if path.is_absolute() {
                        path.to_path_buf()
                    } else {
                        std::path::Path::new(package_root.as_str()).join(path)
                    };
                    if let Ok(absolute) = AbsPathBuf::try_from(absolute.to_string_lossy().as_ref())
                    {
                        found.push(absolute.normalize());
                    }
                }
            }
        }
    }
    found
}

impl Driver {
    /// Load the workspace in the current directory exactly as `rust-analyzer scip .` does.
    fn load(config_path: Option<String>) -> Result<Self> {
        let root = AbsPathBuf::assert_utf8(std::env::current_dir()?.join(".")).normalize();
        Self::load_at(root, config_path, &FxHashMap::default())
    }

    /// Load the workspace at `root`; `extra_env` is added to the environment of the cargo runs
    /// (tests give it a private target directory).
    fn load_at(
        root: AbsPathBuf,
        config_path: Option<String>,
        extra_env: &FxHashMap<String, Option<String>>,
    ) -> Result<Self> {
        let mut config = Config::new(
            root.clone(),
            lsp_types::ClientCapabilities::default(),
            vec![],
            None,
        );
        if let Some(path) = config_path {
            let mut file = std::io::BufReader::new(File::open(path)?);
            let json = serde_json::from_reader(&mut file)?;
            let mut change = ConfigChange::default();
            change.change_client_config(json);
            (config, _, _) = config.apply_change(change);
        }
        let load_config = LoadCargoConfig {
            load_out_dirs_from_check: true,
            with_proc_macro_server: ProcMacroServerChoice::Sysroot,
            prefill_caches: true,
            num_worker_threads: num_cpus::get_physical(),
            proc_macro_processes: config.proc_macro_num_processes(),
        };
        let mut cargo_config = config.cargo(None);
        cargo_config
            .extra_env
            .extend(extra_env.iter().map(|(k, v)| (k.clone(), v.clone())));
        let progress = &|message| eprintln!("driver: Loading {message}");
        // load_cargo::load_workspace_at, keeping the workspace for its targets and folders.
        let manifest = ProjectManifest::discover_single(&root)?;
        let mut workspace = ProjectWorkspace::load(manifest, &cargo_config, progress)?;
        let build_scripts = workspace.run_build_scripts(&cargo_config, progress)?;
        if let Some(error) = build_scripts.error() {
            eprintln!("driver: build scripts: {error}");
        }
        workspace.set_build_scripts(build_scripts);
        let folders = ProjectFolders::new(std::slice::from_ref(&workspace), &[], None);
        let mut targets = FxHashMap::default();
        let target_dir = std::env::var("CARGO_TARGET_DIR")
            .ok()
            .and_then(|dir| AbsPathBuf::try_from(dir.as_str()).ok())
            .unwrap_or_else(|| root.join("target"));
        let mut inputs = BuildInputs::default();
        if let ProjectWorkspaceKind::Cargo { cargo, .. } = &workspace.kind {
            inputs = build_inputs(cargo, &target_dir);
            for package in cargo.packages() {
                if !cargo[package].is_local {
                    continue;
                }
                for &target in &cargo[package].targets {
                    targets.insert(cargo[target].root.clone(), cargo[target].kind);
                }
            }
        }
        let (db, vfs, _proc_macros) =
            load_cargo::load_workspace(workspace, &cargo_config.extra_env, &load_config)?;
        Ok(Self {
            host: AnalysisHost::with_database(db),
            vfs,
            root,
            load: folders.load,
            source_root_config: folders.source_root_config,
            targets,
            build_inputs: inputs,
            state: None,
        })
    }

    fn absolute(&self, relative: &str) -> AbsPathBuf {
        self.root.join(relative)
    }

    fn file_id(&self, relative: &str) -> Option<FileId> {
        let path = VfsPath::from(self.absolute(relative));
        match self.vfs.file_id(&path) {
            Some((file_id, vfs::FileExcluded::No)) => Some(file_id),
            _ => None,
        }
    }

    /// Every workspace file's path relative to the root, as the CLI's `get_relative_filepath`.
    fn paths(&self) -> FxHashMap<FileId, String> {
        self.vfs
            .iter()
            .filter_map(|(file_id, path)| {
                let relative = path.as_path()?.strip_prefix(&self.root)?;
                Some((file_id, relative.as_str().to_owned()))
            })
            .collect()
    }

    /// Re-read the step's documents from the worktree and apply them. An added document is
    /// loaded only where the workspace's folders would load it.
    fn apply(&mut self, request: &Request) -> Result<()> {
        for relative in request.changed.iter().chain(&request.added) {
            let path = self.absolute(relative);
            let known = self.file_id(relative).is_some();
            if !known && !self.load.iter().any(|entry| entry.contains_file(&path)) {
                continue;
            }
            let bytes = std::fs::read(&path).with_context(|| format!("read {relative}"))?;
            self.vfs.set_file_contents(VfsPath::from(path), Some(bytes));
        }
        for relative in &request.deleted {
            if self.file_id(relative).is_some() {
                self.vfs
                    .set_file_contents(VfsPath::from(self.absolute(relative)), None);
            }
        }
        let mut change = hir::ChangeWithProcMacros::default();
        let changes = self.vfs.take_changes();
        let structural = changes
            .values()
            .any(|file| matches!(file.change, vfs::Change::Create(..) | vfs::Change::Delete));
        for (_, file) in changes {
            match file.change {
                vfs::Change::Create(bytes, _) | vfs::Change::Modify(bytes, _) => {
                    change.change_file(file.file_id, String::from_utf8(bytes).ok())
                }
                vfs::Change::Delete => change.change_file(file.file_id, None),
            }
        }
        if structural {
            change.set_roots(self.source_root_config.partition(&self.vfs));
        }
        self.host.apply_change(change);
        Ok(())
    }

    /// The SHA-256 of the text the driver holds for each of `files`, by relative path.
    fn hashes(&self, files: &[FileId], paths: &FxHashMap<FileId, String>) -> Result<Vec<Value>> {
        let analysis = self.host.analysis();
        let mut out: Vec<(String, String)> = Vec::new();
        for file_id in files {
            let Some(path) = paths.get(file_id) else {
                continue;
            };
            let text = analysis
                .file_text(*file_id)
                .map_err(|_| anyhow!("cancelled"))?;
            out.push((path.clone(), hex(&Sha256::digest(text.as_bytes()))));
        }
        out.sort();
        out.dedup();
        Ok(out
            .into_iter()
            .map(|(path, sha256)| json!({"path": path, "sha256": sha256}))
            .collect())
    }

    fn handle(
        &mut self,
        line: &str,
        receiver: &mpsc::Receiver<Message>,
        sender: &mpsc::Sender<Message>,
    ) {
        let Some(request) = parse(line) else {
            fail(None, "request", "invalid request");
        };
        if let Some(reason) = self.reload_reason(&request) {
            send(json!({"v": PROTOCOL, "id": request.id, "type": "reload", "reason": reason}));
            return;
        }
        let result = match request.op {
            Op::Full => self.full(&request, None, receiver, sender),
            Op::Delta => self.delta(&request, receiver, sender),
        };
        if let Err(error) = result {
            fail(Some(&request.id), "internal", &format!("{error:#}"));
        }
    }

    /// Run `job` on a worker thread. The main thread meanwhile watches for a cancel of
    /// `request` (or the end of input) and then cancels rust-analyzer's queries.
    fn run(
        &mut self,
        job: emit::Job,
        request: &Request,
        receiver: &mpsc::Receiver<Message>,
        sender: &mpsc::Sender<Message>,
    ) -> Result<Option<Output>> {
        let cancel = job.cancel.clone();
        let worker = sender.clone();
        // The sidecar pass reads the emission's snapshot through hir, which needs the database.
        let db = self.host.raw_database().clone();
        let handle = std::thread::Builder::new()
            .name("emit".to_owned())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let emitted = emit::emit(&job);
                    let expansions = extend_all(&job, &db, &emitted);
                    Output {
                        emitted,
                        expansions,
                    }
                }));
                drop(job);
                drop(db);
                let _ = worker.send(Message::Done(Box::new(result)));
            })?;
        let mut end = false;
        let result = loop {
            match receiver.recv() {
                Ok(Message::Done(result)) => break *result,
                Ok(Message::Cancel(id)) if id == request.id => {
                    cancel.store(true, Ordering::SeqCst);
                    // Waits until the worker's snapshot is dropped, which unwinds it.
                    self.host.trigger_cancellation();
                }
                Ok(Message::Cancel(_)) => {}
                Ok(Message::Request(_)) => fail(
                    Some(&request.id),
                    "request",
                    "a request while one is in flight",
                ),
                Ok(Message::Bad(reason)) => fail(Some(&request.id), "request", &reason),
                Ok(Message::End) | Err(_) => {
                    end = true;
                    cancel.store(true, Ordering::SeqCst);
                    self.host.trigger_cancellation();
                }
            }
        };
        let _ = handle.join();
        if end {
            std::process::exit(0);
        }
        // A cancel received before the result wins, even over a completed emission: the
        // reply is then `cancelled`, as the request asked.
        match result {
            _ if cancel.load(Ordering::SeqCst) => Ok(None),
            Ok(emitted) => Ok(Some(emitted)),
            Err(panic) => {
                let message = panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_else(|| "emission panicked".to_owned());
                Err(anyhow!("emission failed: {message}"))
            }
        }
    }

    /// Write the index and its sidecar (one entry per written document, in the index's order),
    /// each straight to its file: neither is copied or encoded whole in memory first (#1840).
    /// Returns the sidecar's `{bytes, sha256}` for the reply.
    fn write_output(
        &self,
        request: &Request,
        documents: &[&scip_types::Document],
        external_symbols: Vec<scip_types::SymbolInformation>,
        entries: &[&str],
    ) -> Result<Value> {
        let mut index = self.create(&request.output)?;
        write_index(
            &mut index,
            emit::metadata(&request.project_root),
            documents,
            external_symbols,
        )
        .with_context(|| format!("write {}", request.output))?;
        let mut sidecar = Hashed {
            out: std::io::BufWriter::new(self.create(&request.expansions)?),
            bytes: 0,
            sha256: Sha256::new(),
        };
        write_sidecar(&mut sidecar, entries)
            .with_context(|| format!("write {}", request.expansions))?;
        Ok(json!({"bytes": sidecar.bytes, "sha256": hex(&sidecar.sha256.finalize())}))
    }

    fn create(&self, relative: &str) -> Result<File> {
        let path = self
            .root
            .as_path()
            .parent()
            .ok_or_else(|| anyhow!("the worktree has no parent"))?
            .join(relative);
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("create {relative}"))
    }

    /// A full emission at `request.revision`, asked for or escalated for `reason`.
    fn full(
        &mut self,
        request: &Request,
        reason: Option<String>,
        receiver: &mpsc::Receiver<Message>,
        sender: &mpsc::Sender<Message>,
    ) -> Result<()> {
        // Applying is idempotent, so an escalated delta's step may be applied again.
        self.apply(request)?;
        self.state = None;
        let paths = Arc::new(self.paths());
        let job = emit::Job {
            analysis: self.host.analysis(),
            paths: paths.clone(),
            workspace_root: self.root.clone(),
            only: None,
            seed: None,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let Some(Output {
            emitted,
            expansions,
        }) = self.run(job, request, receiver, sender)?
        else {
            send(json!({"v": PROTOCOL, "id": request.id, "type": "cancelled", "revision": null}));
            return Ok(());
        };
        let analysed: Vec<FileId> = paths
            .iter()
            .filter(|(_, path)| path.ends_with(".rs"))
            .map(|(file_id, _)| *file_id)
            .collect();
        let documents = self.hashes(&analysed, &paths)?;
        let mut emitted_paths = Vec::new();
        let mut written = Vec::new();
        let mut entries = Vec::new();
        for (file_id, document) in &emitted.documents {
            if let Some(document) = document {
                emitted_paths.push(document.relative_path.clone());
                written.push(document);
                entries.push(entry(&expansions, *file_id)?);
            }
        }
        if written.is_empty() {
            bail!("no files got indexed");
        }
        let sidecar = self.write_output(request, &written, emitted.external_symbols, &entries)?;
        self.state = Some(Emission {
            revision: request.revision.clone(),
            history: VecDeque::from([(request.revision.clone(), FxHashSet::default())]),
            order: Arc::new(emitted.added),
            outputs: emitted.documents.into_iter().collect(),
            expansions,
        });
        let mut reply = json!({
            "v": PROTOCOL,
            "id": request.id,
            "type": "done",
            "mode": "full",
            "rustAnalyzer": rust_analyzer_version(),
            "emitted": emitted_paths,
            "documents": documents,
            "expansions": sidecar,
        });
        if let Some(reason) = reason {
            reply["reason"] = json!(reason);
        }
        send(reply);
        Ok(())
    }

    fn delta(
        &mut self,
        request: &Request,
        receiver: &mpsc::Receiver<Message>,
        sender: &mpsc::Sender<Message>,
    ) -> Result<()> {
        let from = request.from.as_deref().unwrap_or_default();
        match &self.state {
            Some(state) if state.revision == from => {}
            state => {
                let revision = state.as_ref().map(|state| state.revision.clone());
                send(
                    json!({"v": PROTOCOL, "id": request.id, "type": "stateMismatch", "revision": revision}),
                );
                return Ok(());
            }
        }
        let decided = self.step(request);
        let changed = match decided {
            Ok(changed) => changed,
            Err(Escalation(reason)) => {
                return self.full(request, Some(reason), receiver, sender);
            }
        };
        // The step is applied: whatever happens next, the driver is at `revision`.
        let state = self.state.as_mut().expect("checked above");
        for (_, affected) in state.history.iter_mut() {
            affected.extend(changed.iter().copied());
        }
        state
            .history
            .retain(|(revision, _)| *revision != request.revision);
        state
            .history
            .push_back((request.revision.clone(), FxHashSet::default()));
        while state.history.len() > MAX_HISTORY {
            state.history.pop_front();
        }
        state.revision = request.revision.clone();
        for file_id in &changed {
            state.outputs.remove(file_id);
            state.expansions.remove(file_id);
        }
        let base = request.base.as_deref().unwrap_or_default();
        let Some(affected) = state
            .history
            .iter()
            .find(|(revision, _)| revision == base)
            .map(|(_, affected)| affected.clone())
        else {
            return self.full(request, Some("unknown base".to_owned()), receiver, sender);
        };
        let order = state.order.clone();
        if order.iter().all(|(file_id, _)| affected.contains(file_id)) {
            return self.full(
                request,
                Some("everything affected".to_owned()),
                receiver,
                sender,
            );
        }
        let missing: FxHashSet<FileId> = affected
            .iter()
            .filter(|file_id| !state.outputs.contains_key(file_id))
            .copied()
            .collect();
        let paths = Arc::new(self.paths());
        if !missing.is_empty() {
            let job = emit::Job {
                analysis: self.host.analysis(),
                paths: paths.clone(),
                workspace_root: self.root.clone(),
                only: Some(missing.clone()),
                seed: Some(order.clone()),
                cancel: Arc::new(AtomicBool::new(false)),
            };
            let Some(Output {
                emitted,
                expansions,
            }) = self.run(job, request, receiver, sender)?
            else {
                send(
                    json!({"v": PROTOCOL, "id": request.id, "type": "cancelled", "revision": request.revision}),
                );
                return Ok(());
            };
            let state = self.state.as_mut().expect("checked above");
            for (file_id, document) in emitted.documents {
                state.outputs.insert(file_id, document);
            }
            state.expansions.extend(expansions);
            if missing
                .iter()
                .any(|file_id| !state.outputs.contains_key(file_id))
            {
                return self.full(request, Some("replay state".to_owned()), receiver, sender);
            }
        }
        let state = self.state.as_ref().expect("checked above");
        let mut reemitted = BTreeSet::new();
        let mut emitted = Vec::new();
        let mut written = Vec::new();
        let mut entries = Vec::new();
        for (file_id, _) in order.iter() {
            if !affected.contains(file_id) {
                continue;
            }
            let Some(path) = paths.get(file_id) else {
                continue;
            };
            reemitted.insert(path.clone());
            if let Some(Some(document)) = state.outputs.get(file_id) {
                emitted.push(path.clone());
                written.push(document);
                entries.push(entry(&state.expansions, *file_id)?);
            }
        }
        if written.is_empty() {
            return self.full(request, Some("empty delta".to_owned()), receiver, sender);
        }
        // Every document of the delta, cached output included, and every changed one.
        let mut analysed: Vec<FileId> = changed.iter().copied().collect();
        analysed.extend(missing);
        analysed.extend(affected.iter().copied());
        let documents = self.hashes(&analysed, &paths)?;
        let sidecar = self.write_output(request, &written, Vec::new(), &entries)?;
        send(json!({
            "v": PROTOCOL,
            "id": request.id,
            "type": "done",
            "mode": "delta",
            "rustAnalyzer": rust_analyzer_version(),
            "reemitted": reemitted,
            "emitted": emitted,
            "documents": documents,
            "expansions": sidecar,
        }));
        Ok(())
    }

    /// Apply a delta step, deciding first whether the dependents rule bounds it: every changed
    /// document keeps its shape, belongs only to lib, bin, test, example or bench targets, and
    /// no changed body's macro calls expand to an item, before or after. Returns the changed
    /// documents, or why the step escalates (the step is applied either way).
    fn step(&mut self, request: &Request) -> std::result::Result<FxHashSet<FileId>, Escalation> {
        let escalate = |reason: &str| Escalation(reason.to_owned());
        if !request.added.is_empty() || !request.deleted.is_empty() {
            self.apply(request)
                .map_err(|e| escalate(&format!("{e:#}")))?;
            return Err(escalate("documents added or deleted"));
        }
        let mut verdict = Ok(());
        let mut changed = FxHashSet::default();
        // (file, changed bodies' ranges after the step)
        let mut bodies_after: Vec<(FileId, Vec<syntax::TextRange>)> = Vec::new();
        for relative in &request.changed {
            let Some(file_id) = self.file_id(relative) else {
                verdict = Err(escalate("document outside the workspace"));
                break;
            };
            let edition = match self.crate_edition(file_id) {
                Ok(edition) => edition,
                Err(reason) => {
                    verdict = Err(escalate(reason));
                    break;
                }
            };
            let old = match self.host.analysis().file_text(file_id) {
                Ok(text) => text.to_string(),
                Err(_) => {
                    verdict = Err(escalate("cancelled"));
                    break;
                }
            };
            let new = match std::fs::read(self.absolute(relative)).map(String::from_utf8) {
                Ok(Ok(text)) => text,
                _ => {
                    verdict = Err(escalate("unreadable document"));
                    break;
                }
            };
            changed.insert(file_id);
            if old == new {
                continue;
            }
            let (before, after) = match (shape::shape(&old, edition), shape::shape(&new, edition)) {
                (Ok(before), Ok(after)) => (before, after),
                (Err(reason), _) | (_, Err(reason)) => {
                    verdict = Err(escalate(reason));
                    break;
                }
            };
            if !before.same(&after) || before.bodies.len() != after.bodies.len() {
                verdict = Err(escalate("shape changed"));
                break;
            }
            let mut ranges = Vec::new();
            for (old_body, new_body) in before.bodies.iter().zip(&after.bodies) {
                if old_body.text == new_body.text {
                    continue;
                }
                if let Err(reason) = self.check_macros(file_id, old_body.range) {
                    verdict = Err(escalate(reason));
                    break;
                }
                ranges.push(new_body.range);
            }
            if verdict.is_err() {
                break;
            }
            bodies_after.push((file_id, ranges));
        }
        self.apply(request)
            .map_err(|e| escalate(&format!("{e:#}")))?;
        verdict?;
        for (file_id, ranges) in bodies_after {
            for range in ranges {
                self.check_macros(file_id, range).map_err(escalate)?;
            }
        }
        Ok(changed)
    }

    /// Why the step needs a new server: it changes an input of a build script or a proc macro,
    /// which this server ran or built once, at load.
    fn reload_reason(&self, request: &Request) -> Option<String> {
        let paths = request
            .changed
            .iter()
            .chain(&request.added)
            .chain(&request.deleted)
            .chain(&request.others);
        for relative in paths {
            if self.build_inputs.contains(&self.absolute(relative)) {
                return Some(format!("build input {relative}"));
            }
        }
        // A target Cargo discovers by file name, such as a new `build.rs`, changes the crate
        // graph and the build scripts without a manifest change; so does removing the root of
        // any loaded target, wherever the manifest put it.
        for relative in request.added.iter().chain(&request.deleted) {
            if self.build_inputs.discovers(&self.absolute(relative)) {
                return Some(format!("target added or removed {relative}"));
            }
        }
        for relative in &request.deleted {
            if self.targets.contains_key(&self.absolute(relative)) {
                return Some(format!("target root removed {relative}"));
            }
        }
        for relative in &request.changed {
            let Some(file_id) = self.file_id(relative) else {
                continue;
            };
            let Ok(crates) = self.host.analysis().crates_for(file_id) else {
                return Some("cancelled".to_owned());
            };
            let db = self.host.raw_database();
            for krate in crates {
                let data = krate.data(db);
                let kind = self
                    .vfs
                    .file_path(data.root_file_id)
                    .as_path()
                    .and_then(|path| self.targets.get(&path.to_path_buf()));
                if data.is_proc_macro
                    || matches!(
                        kind,
                        Some(
                            TargetKind::BuildScript
                                | TargetKind::Lib {
                                    is_proc_macro: true
                                }
                        )
                    )
                {
                    return Some(format!("build script or proc macro {relative}"));
                }
            }
        }
        None
    }

    /// The edition of the crates `file_id` belongs to, when every one of them is a lib, bin,
    /// test, example or bench target of a local package (not a build script, not a proc macro).
    fn crate_edition(&self, file_id: FileId) -> std::result::Result<Edition, &'static str> {
        let db = self.host.raw_database();
        let crates = self
            .host
            .analysis()
            .crates_for(file_id)
            .map_err(|_| "cancelled")?;
        let mut edition = None;
        if crates.is_empty() {
            return Err("not a module");
        }
        for krate in crates {
            let data = krate.data(db);
            if data.is_proc_macro {
                return Err("proc-macro crate");
            }
            let root = self.vfs.file_path(data.root_file_id);
            let kind = root
                .as_path()
                .and_then(|path| self.targets.get(&path.to_path_buf()))
                .ok_or("not a workspace target")?;
            match kind {
                TargetKind::Lib {
                    is_proc_macro: false,
                }
                | TargetKind::Bin
                | TargetKind::Test
                | TargetKind::Example
                | TargetKind::Bench => {}
                _ => return Err("build script or other target"),
            }
            edition.get_or_insert(data.edition);
        }
        edition.ok_or("not a module")
    }

    /// Whether the macro calls in the body at `range` of `file_id`, in the database's current
    /// state, expand (recursively) to no item. An unresolved call counts as one.
    fn check_macros(
        &self,
        file_id: FileId,
        range: syntax::TextRange,
    ) -> std::result::Result<(), &'static str> {
        let db = self.host.raw_database();
        hir::attach_db(db, || {
            let sema = hir::Semantics::new(db);
            let file = sema.parse_guess_edition(file_id);
            let body = file
                .syntax()
                .descendants()
                .find(|node| {
                    node.kind() == syntax::SyntaxKind::BLOCK_EXPR && node.text_range() == range
                })
                .ok_or("body not found")?;
            let mut queue: Vec<(ast::MacroCall, usize)> = body
                .descendants()
                .filter_map(ast::MacroCall::cast)
                .map(|call| (call, 0))
                .collect();
            let mut expanded = 0;
            while let Some((call, depth)) = queue.pop() {
                expanded += 1;
                if depth >= MAX_EXPANSION_DEPTH || expanded > MAX_EXPANSIONS {
                    return Err("macro expansion too deep");
                }
                let expansion = sema.expand_macro_call(&call).ok_or("unresolved macro")?;
                for node in expansion.value.descendants() {
                    if shape::is_item(&node) {
                        return Err("macro expands to an item");
                    }
                    if let Some(nested) = ast::MacroCall::cast(node) {
                        queue.push((nested, depth + 1));
                    }
                }
            }
            Ok(())
        })
    }
}

/// A written document's sidecar entry; the pass makes one for every written document.
fn entry(expansions: &Entries, file_id: FileId) -> Result<&str> {
    expansions
        .get(&file_id)
        .map(|entry| &**entry)
        .ok_or_else(|| anyhow!("a written document without its expansions entry"))
}

/// The bytes `Index::write_to_bytes` gives for these fields, without building the index.
fn write_index(
    out: &mut dyn Write,
    metadata: scip_types::Metadata,
    documents: &[&scip_types::Document],
    external_symbols: Vec<scip_types::SymbolInformation>,
) -> Result<()> {
    use protobuf::Message as _;
    /// `scip.Index.documents`, between `metadata` (1) and `external_symbols` (3).
    const DOCUMENTS: u32 = 2;
    let mut coded = protobuf::CodedOutputStream::new(&mut *out);
    scip_types::Index {
        metadata: Some(metadata).into(),
        ..Default::default()
    }
    .write_to(&mut coded)?;
    for document in documents {
        coded.write_tag(DOCUMENTS, protobuf::rt::WireType::LengthDelimited)?;
        coded.write_message_no_tag(*document)?;
    }
    scip_types::Index {
        external_symbols,
        ..Default::default()
    }
    .write_to(&mut coded)?;
    // This hands its bytes to `out`, but does not flush `out`.
    coded.flush()?;
    drop(coded);
    out.flush()?;
    Ok(())
}

/// The sidecar `{"v", "documents"}` around entries that are already encoded.
fn write_sidecar(out: &mut impl Write, entries: &[&str]) -> std::io::Result<()> {
    let empty = json!({"v": extend::FORMAT, "documents": []}).to_string();
    let (head, tail) = empty.split_once(']').expect("an empty documents array");
    out.write_all(head.as_bytes())?;
    for (at, entry) in entries.iter().enumerate() {
        if at > 0 {
            out.write_all(b",")?;
        }
        out.write_all(entry.as_bytes())?;
    }
    write!(out, "]{tail}")?;
    out.flush()
}

/// A writer that counts and hashes what it passes on.
struct Hashed<W> {
    out: W,
    bytes: u64,
    sha256: Sha256,
}

impl<W: Write> Write for Hashed<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let written = self.out.write(bytes)?;
        self.sha256.update(&bytes[..written]);
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod extend_tests;

#[cfg(test)]
mod output_tests {
    use super::*;
    use protobuf::Message as _;

    /// What is streamed equals the whole index and sidecar encoded at once.
    #[test]
    fn streamed_output_equals_the_whole_encoding() {
        let symbol = |name: &str| scip_types::SymbolInformation {
            symbol: name.to_owned(),
            ..Default::default()
        };
        let document = |path: &str, symbols| scip_types::Document {
            relative_path: path.to_owned(),
            symbols,
            ..Default::default()
        };
        // Larger than the stream's 8 KiB buffer, so it is written in several parts.
        let long = document("a.rs", vec![symbol(&"a".repeat(80)); 250]);
        assert!(long.write_to_bytes().unwrap().len() > 16 * 1024);
        let documents = [
            long,
            document("", Vec::new()),
            document("b.rs", vec![symbol("b")]),
        ];
        let entries = [
            json!({"path": "a.rs", "uses": [[1, "\u{e9}\"]"]]}),
            json!({"path": "b.rs"}),
        ];
        for count in 0..=documents.len() {
            for external_symbols in [vec![], vec![symbol("x"), symbol("y")]] {
                let index = scip_types::Index {
                    metadata: Some(emit::metadata("file:///w")).into(),
                    documents: documents[..count].to_vec(),
                    external_symbols: external_symbols.clone(),
                    special_fields: Default::default(),
                };
                let mut out = Vec::new();
                write_index(
                    &mut out,
                    emit::metadata("file:///w"),
                    &documents[..count].iter().collect::<Vec<_>>(),
                    external_symbols,
                )
                .unwrap();
                assert_eq!(out, index.write_to_bytes().unwrap());
            }
        }
        for count in 0..=entries.len() {
            let texts: Vec<String> = entries[..count].iter().map(Value::to_string).collect();
            let mut out = Hashed {
                out: Vec::new(),
                bytes: 0,
                sha256: Sha256::new(),
            };
            write_sidecar(
                &mut out,
                &texts.iter().map(String::as_str).collect::<Vec<_>>(),
            )
            .unwrap();
            let whole = serde_json::to_vec(
                &json!({"v": extend::FORMAT, "documents": entries[..count].to_vec()}),
            )
            .unwrap();
            assert_eq!(out.out, whole);
            assert_eq!(out.bytes, whole.len() as u64);
            assert_eq!(out.sha256.finalize(), Sha256::digest(&whole));
        }
    }

    /// A file that takes `room` bytes, and then fails, or that fails when flushed.
    struct Failing {
        room: usize,
        flushes: bool,
    }

    impl Write for Failing {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.room == 0 {
                return Err(std::io::Error::other("write failed"));
            }
            let written = bytes.len().min(self.room);
            self.room -= written;
            Ok(written)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            if self.flushes {
                Ok(())
            } else {
                Err(std::io::Error::other("flush failed"))
            }
        }
    }

    /// A failed write or flush is returned, at whichever byte it happens, so no `done` follows
    /// a short file. The sidecar goes through the buffer the driver gives it.
    #[test]
    fn a_failed_write_or_flush_is_returned() {
        let document = scip_types::Document {
            relative_path: "a".repeat(20 * 1024),
            ..Default::default()
        };
        let index = |out: &mut Failing| {
            // The large document is written through. This small last field stays in protobuf's
            // buffer until its flush.
            let last = scip_types::SymbolInformation {
                symbol: "x".to_owned(),
                ..Default::default()
            };
            write_index(out, emit::metadata("file:///w"), &[&document], vec![last])
                .map_err(|error| format!("{error:#}"))
        };
        let entry = json!({"path": "a".repeat(20 * 1024)}).to_string();
        let sidecar = |out: &mut Failing| {
            let mut out = Hashed {
                out: std::io::BufWriter::new(out),
                bytes: 0,
                sha256: Sha256::new(),
            };
            write_sidecar(&mut out, &[&entry]).map_err(|error| error.to_string())
        };
        failures_are_returned(index);
        failures_are_returned(sidecar);
    }

    fn failures_are_returned(write: impl Fn(&mut Failing) -> Result<(), String>) {
        let file = |room, flushes| Failing { room, flushes };
        let mut whole = file(usize::MAX, true);
        write(&mut whole).unwrap();
        let length = usize::MAX - whole.room;
        write(&mut file(length, true)).unwrap();
        for room in [0, 1, 10 * 1024, length - 1] {
            let error = write(&mut file(room, true)).unwrap_err();
            assert!(error.contains("write failed"), "{room}: {error}");
        }
        let error = write(&mut file(length, false)).unwrap_err();
        assert!(error.contains("flush failed"), "{error}");
    }
}

#[cfg(test)]
mod tests {
    use super::{AbsPathBuf, BuildInputs, discovered_target};

    /// A build script the manifest names (`build = "tools/configure.rs"`) is an input itself,
    /// whatever its `rerun-if-changed` list names.
    #[test]
    fn a_loaded_build_script_root_is_an_input_wherever_it_is() {
        let path = |text: &str| AbsPathBuf::try_from(text).unwrap();
        let inputs = BuildInputs {
            packages: vec![path("/w/conf")],
            dirs: Vec::new(),
            paths: vec![
                path("/w/conf/names.txt"),
                path("/w/conf/tools/configure.rs"),
            ],
        };
        assert!(inputs.contains(&path("/w/conf/tools/configure.rs")));
        assert!(inputs.contains(&path("/w/conf/names.txt")));
        assert!(!inputs.contains(&path("/w/conf/src/lib.rs")));
        // Not a name Cargo discovers: only the loaded root catches it.
        assert!(!inputs.discovers(&path("/w/conf/tools/configure.rs")));
    }

    #[test]
    fn targets_cargo_discovers_by_name() {
        for path in [
            "build.rs",
            "src/main.rs",
            "src/lib.rs",
            "src/bin/tool.rs",
            "src/bin/tool/main.rs",
            "examples/demo.rs",
            "tests/it.rs",
            "tests/suite/main.rs",
            "benches/b.rs",
        ] {
            assert!(discovered_target(path), "{path}");
        }
        for path in [
            "src/util.rs",
            "src/bin/tool/helper.rs",
            "tests/common/mod.rs",
            "build/x.rs",
            "examples/readme.md",
        ] {
            assert!(!discovered_target(path), "{path}");
        }
    }
}
