//! A resident run's use of its server (#1417; design in the #1417 amendments). The run holds the
//! server's lease from `ResidentOwner`; this module is what it says on the lease: the resident
//! row's command, the driver's ready handshake, one NDJSON request and its bounded reply, the
//! server's `worktree.json`, and the decision whether a use asks for a delta or a full emission.
//!
//! scip-typescript's driver is `drivers/scip-typescript-resident.cjs`, compiled in.
//! rust-analyzer's (#1419) and Pyrefly's (#1508) are released native binaries beside `trellis`
//! (`trellis-rust-analyzer-driver`, `trellis-pyrefly-driver`), pinned per target by the pin's
//! qualified delta mode; without a qualified one the run keeps its batch command. The test stub
//! speaks every protocol under test-support.
//! scip-java's (#1547) is Trellis itself, `trellis resident-java-driver` (`java_driver.rs`),
//! run in the checkout with a warm Gradle build; its pin's delta mode names the driver's hash.
pub use super::detect::NativeDriver;
use super::detect::{Declared, Resolution};
use super::profiles::{self, CommandSpec, Row, Rules, Stub, Target};
use super::resident::{Handshake, ServerIo};
use super::worktree::ServerManifest;
use super::{ProducerName, TrustProfile};
use crate::batch_descriptor::{
    DeltaBase, Descriptor, DescriptorComponents, GenerationRuntime, GenerationTrust,
};
use crate::scip_admission::PinnedProducer;
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

/// The driver's file name under a server's `driver/`.
pub const DRIVER_FILE: &str = "scip-typescript-resident.cjs";
/// The driver Trellis writes, never one read from the checkout.
pub const DRIVER: &[u8] = include_bytes!("drivers/scip-typescript-resident.cjs");
/// The driver's SHA-256, fixed by build.rs.
pub use crate::producer_pin::SCIP_TYPESCRIPT_DRIVER_SHA256 as DRIVER_SHA256;
/// The name of the driver's entry in a resident batch's `generation.runtime` (#1417 identity).
pub const DRIVER_RUNTIME: &str = "trellis-scip-typescript-driver";
/// The longest protocol line either side accepts.
pub const MAX_LINE: usize = 1024 * 1024;
/// The protocol version of every line.
const PROTOCOL: u64 = 1;
/// rust-analyzer's protocol (#1690 A2): each request also names an expansion sidecar, `ready`
/// announces its format, and `done` echoes its length and SHA-256.
pub const EXPANSIONS_PROTOCOL: u64 = 2;

/// The run record's note when a checkout's project references keep the run on its batch
/// command (owner ruling, #1417 question 6).
pub const PROJECT_REFERENCES: &str = "resident: project references unsupported";

/// How long a server may take to acknowledge an in-band cancel before it is stopped (A2).
pub const CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// The resident driver a row runs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Driver {
    /// The compiled-in scip-typescript driver (#1417).
    TypeScript,
    /// A released native driver, rust-analyzer's (#1419) or Pyrefly's (#1508): the installed
    /// binary, and its SHA-256, which the pin's delta mode qualifies for this target.
    Native {
        kind: NativeDriver,
        path: PathBuf,
        sha256: String,
    },
    /// scip-java's driver (#1547), in the running `trellis`: the build launcher it runs (the
    /// checkout's `gradlew`, or `gradle` from the declared `PATH`) and the Gradle tasks the
    /// workspace excludes from its builds.
    Java {
        build: PathBuf,
        exclude_tasks: Vec<String>,
    },
}

/// The name of scip-java's driver entry in a resident batch's `generation.runtime` (#1547).
pub const JAVA_DRIVER_RUNTIME: &str = "trellis-scip-java-driver";
/// The run record's notes when scip-java keeps its batch command (#1547): only a trusted Gradle
/// build has a resident row.
pub const JAVA_RESTRICTED: &str = "resident: unsupported (restricted profile)";
pub const JAVA_NOT_GRADLE: &str = "resident: unsupported (not a Gradle build)";

impl Driver {
    /// The driver's file under a server's `driver/`; scip-java's is the running `trellis`, so
    /// it has none.
    pub fn file(&self) -> &'static str {
        match self {
            Self::TypeScript => DRIVER_FILE,
            Self::Native { kind, .. } => kind.file(),
            Self::Java { .. } => super::java_driver::SUBCOMMAND,
        }
    }

    pub fn sha256(&self) -> &str {
        match self {
            Self::TypeScript => DRIVER_SHA256,
            Self::Native { sha256, .. } => sha256,
            Self::Java { .. } => super::java_driver::DRIVER_SHA256,
        }
    }

    pub fn runtime_name(&self) -> &'static str {
        match self {
            Self::TypeScript => DRIVER_RUNTIME,
            Self::Native { kind, .. } => kind.file(),
            Self::Java { .. } => JAVA_DRIVER_RUNTIME,
        }
    }

    /// scip-java's driver: it runs in the checkout (#1528), answers an in-band cancel, and may
    /// answer that the build failed.
    pub fn is_java(&self) -> bool {
        matches!(self, Self::Java { .. })
    }

    /// Whether the driver answers an in-band cancel (#1419 A2; #1547).
    pub fn answers_cancel(&self) -> bool {
        self.is_native() || self.is_java()
    }

    /// A native driver: it answers an in-band cancel (#1419 A2), asks for a new server when a
    /// step changes what it loaded once (`reload`), is restarted when the server's inputs change
    /// (#1419 Q7), and echoes the hash of every text it analysed.
    pub fn is_native(&self) -> bool {
        matches!(self, Self::Native { .. })
    }

    /// The protocol the driver speaks: rust-analyzer's is 2, which writes an expansion
    /// sidecar beside each artifact (#1690); every other driver's is 1.
    pub fn protocol(&self) -> u64 {
        if self.writes_expansions() {
            EXPANSIONS_PROTOCOL
        } else {
            PROTOCOL
        }
    }

    /// Whether the driver writes an expansion sidecar beside each artifact (#1690).
    pub fn writes_expansions(&self) -> bool {
        self.native().is_some_and(NativeDriver::writes_expansions)
    }

    /// The native driver's kind.
    pub fn native(&self) -> Option<NativeDriver> {
        match self {
            Self::Native { kind, .. } => Some(*kind),
            Self::TypeScript | Self::Java { .. } => None,
        }
    }
}

/// The native driver `target`'s resident row runs: rust-analyzer's or Pyrefly's, and the test
/// stub's when a test-support daemon has `TRELLIS_TEST_RESIDENT_DRIVER=rust` or `=pyrefly`.
pub fn native_row(target: Target) -> Option<NativeDriver> {
    match target {
        Target::Real(producer) => NativeDriver::of(producer),
        Target::Stub if cfg!(feature = "test-support") => {
            match std::env::var("TRELLIS_TEST_RESIDENT_DRIVER").as_deref() {
                Ok("rust") => Some(NativeDriver::RustAnalyzer),
                Ok("pyrefly") => Some(NativeDriver::Pyrefly),
                _ => None,
            }
        }
        Target::Stub => None,
    }
}

/// Whether `target`'s resident row is scip-java's (#1547). The test stub's is too when a
/// test-support daemon has `TRELLIS_TEST_RESIDENT_DRIVER=java`: its pin records no scip-java
/// delta mode, so it stands for a build that does not qualify the Java driver (#1558).
pub fn java_row(target: Target) -> bool {
    match target {
        Target::Real(ProducerName::ScipJava) => true,
        #[cfg(feature = "test-support")]
        Target::Stub => std::env::var("TRELLIS_TEST_RESIDENT_DRIVER").as_deref() == Ok("java"),
        _ => false,
    }
}

/// The driver `row`'s resident mode runs, or the note of why the run keeps its batch command:
/// a native driver must be installed with a SHA-256 the pin's delta mode qualifies for this
/// target (#1419 design §6, #1508: without a passing record the resident row is not used).
/// scip-typescript's compiled-in driver always runs; only its deltas need the qualification
/// ([`delta_engine_on`], #1575).
pub fn driver(row: &Row, pin: &PinnedProducer) -> std::result::Result<Driver, &'static str> {
    if row.target == Target::Real(ProducerName::ScipJava) {
        return Err("resident: no driver");
    }
    let Some(kind) = native_row(row.target) else {
        return Ok(Driver::TypeScript);
    };
    let (path, sha256) = super::detect::native_resident_driver(kind, pin)?;
    Ok(Driver::Native { kind, path, sha256 })
}

/// The TypeScript version scip-typescript's compiled-in driver may emit deltas for in a build
/// for `target`: the one `pin`'s delta mode names, when it qualifies the driver there (#1558).
/// Without it the resident driver stays on and emits in full only, which the run records as
/// `resident: full (not qualified)` (#1575): an unqualified delta can yield wrong evidence
/// silently, while a full emission is admitted as any full batch is. The test-support
/// stand-in's version is the stub's.
pub fn delta_engine_on(pin: &PinnedProducer, target: &str) -> Option<String> {
    if !crate::producer_pin::delta_qualified_on(pin, target) {
        return None;
    }
    if let Some(mode) = crate::producer_pin::delta_mode(pin) {
        return Some(mode.typescript_version);
    }
    cfg!(feature = "test-support").then(|| super::run::STUB_TYPESCRIPT.to_owned())
}

/// scip-java's driver (#1547), for a trusted Gradle build whose pin's delta mode qualifies the
/// driver compiled into this `trellis` for this build's target (`resident: not qualified`
/// otherwise, and the run keeps its batch command, #1558): the build launcher
/// the plan approved (`java.buildLauncher`) and the workspace's excluded tasks
/// (`java.residentExcludeTasks`).
pub fn java_driver(
    pin: &PinnedProducer,
    settings: &[super::settings::Setting],
    workspace: &Path,
) -> std::result::Result<Driver, &'static str> {
    java_driver_on(pin, settings, workspace, crate::producer_pin::BUILD_TARGET)
}

/// [`java_driver`] in a build for `target`.
fn java_driver_on(
    pin: &PinnedProducer,
    settings: &[super::settings::Setting],
    workspace: &Path,
    target: &str,
) -> std::result::Result<Driver, &'static str> {
    if !crate::producer_pin::java_delta_qualified_on(pin, target) {
        return Err(super::detect::NOT_QUALIFIED);
    }
    let value = |name: &str| {
        settings
            .iter()
            .find(|setting| setting.name == name)
            .map(|setting| setting.value.clone())
    };
    let build = match value(super::settings::JAVA_BUILD_LAUNCHER)
        .as_ref()
        .and_then(Value::as_str)
    {
        Some("gradlew") => workspace.join("gradlew"),
        Some("gradle") => PathBuf::from("gradle"),
        _ => return Err(JAVA_NOT_GRADLE),
    };
    let exclude_tasks = value(super::settings::JAVA_RESIDENT_EXCLUDE_TASKS)
        .and_then(|value| serde_json::from_value::<Vec<String>>(value).ok())
        .unwrap_or_default();
    Ok(Driver::Java {
        build,
        exclude_tasks,
    })
}

/// The driver entry a resident batch adds to `generation.runtime`. It makes the resident
/// emitter's identity distinct from the batch command's (Decision 0005; #1416 rule 2), so a CLI
/// batch, or a batch of another driver, is never a resident delta's base.
pub fn runtime_entry(driver: &Driver) -> GenerationRuntime {
    GenerationRuntime {
        name: driver.runtime_name().to_owned(),
        sha256: driver.sha256().to_owned(),
    }
}

/// `runtime` with the driver entry, sorted by name as the generation table requires.
pub fn with_driver(mut runtime: Vec<GenerationRuntime>, driver: &Driver) -> Vec<GenerationRuntime> {
    let name = driver.runtime_name();
    runtime.retain(|entry| entry.name != name);
    runtime.push(runtime_entry(driver));
    runtime.sort_by(|a, b| a.name.cmp(&b.name));
    runtime
}

/// Why `row`'s resident mode does not serve this run, if it does not: a checkout whose
/// scip-typescript plan tries package projects or has references runs the batch command
/// (`typescript.projectReferences` is not `[]`), and scip-java's resident row serves only a
/// trusted Gradle build (#1547).
pub fn unserved(row: &Row, settings: &[super::settings::Setting]) -> Option<&'static str> {
    let value = |name: &str| {
        settings
            .iter()
            .find(|setting| setting.name == name)
            .map(|setting| &setting.value)
    };
    match row.target {
        Target::Real(ProducerName::ScipTypescript) => {
            if value(super::worktree::PACKAGE_SETTING)
                .and_then(|value| value.get("workspaceLinksActive"))
                .and_then(Value::as_bool)
                == Some(true)
            {
                Some(super::worktree::LINK_BATCH_REASON)
            } else if value(super::worktree::PACKAGE_SETTING)
                .and_then(|value| value.get("candidates"))
                .and_then(Value::as_array)
                .is_some_and(|candidates| !candidates.is_empty())
            {
                Some(super::worktree::PACKAGE_BATCH_REASON)
            } else {
                value("typescript.projectReferences")
                    .is_some_and(|value| !value.as_array().is_some_and(Vec::is_empty))
                    .then_some(PROJECT_REFERENCES)
            }
        }
        Target::Real(ProducerName::ScipJava) if row.trust == TrustProfile::Restricted => {
            Some(JAVA_RESTRICTED)
        }
        Target::Real(ProducerName::ScipJava) => (value("java.buildTool").and_then(Value::as_str)
            != Some("Gradle"))
        .then_some(JAVA_NOT_GRADLE),
        _ => None,
    }
}

/// The resident command of `row`, with every server path under `server`: the batch row's
/// environment, the row's heap, and the driver at the relative path `../driver/<file>`, run in
/// `<server>/worktree`. rust-analyzer's runs under `rustup run <toolchain>` as the batch command
/// does, with the project's settings file. Pyrefly's takes the batch command's `check`
/// arguments after `--`, without its `--report-scip <output>` ([`pyrefly_check_args`]). The
/// driver hash is in argv, so the server key changes with the driver but not with the server's
/// ID once `server` is a placeholder.
#[allow(clippy::too_many_arguments)]
pub fn command(
    row: &Row,
    resolution: &Resolution,
    declared: &Declared,
    stub: Option<&Stub>,
    pin: &PinnedProducer,
    rules: &Rules,
    server: &str,
    memory_mib: u64,
    resident: &Driver,
) -> Result<CommandSpec> {
    let batch = profiles::command(
        row, resolution, declared, stub, pin, rules, server, memory_mib,
    );
    let driver = format!("../driver/{}", resident.file());
    let sha256 = resident.sha256().to_owned();
    let argv = match row.target {
        Target::Real(ProducerName::RustAnalyzer) => {
            let mut argv = vec![
                resolution.launcher.to_string_lossy().into_owned(),
                "run".to_owned(),
                super::detect::rustup_toolchain(pin).to_owned(),
                driver,
                "--driver-sha256".to_owned(),
                sha256,
            ];
            let config = super::settings::RUST_ANALYZER_CONFIG;
            if rules.generated.iter().any(|file| file.path == config) {
                argv.extend(["--config-path".to_owned(), format!("{server}/{config}")]);
            }
            argv
        }
        Target::Real(ProducerName::Pyrefly) => {
            let mut argv = vec![
                driver,
                "--driver-sha256".to_owned(),
                sha256,
                "--".to_owned(),
            ];
            argv.extend(pyrefly_check_args(&batch.argv)?);
            argv
        }
        Target::Real(ProducerName::ScipTypescript) => {
            let node = resolution
                .node
                .as_ref()
                .ok_or_else(|| anyhow!("producer_unavailable: no node"))?;
            let package = super::detect::scip_typescript_package(&resolution.launcher)
                .ok_or_else(|| anyhow!("producer_unavailable: no scip-typescript package"))?;
            let mut argv = vec![
                node.path.to_string_lossy().into_owned(),
                format!(
                    "--max-old-space-size={}",
                    profiles::node_heap_mib(memory_mib)
                ),
                driver,
                "--package".to_owned(),
                package.to_string_lossy().into_owned(),
                "--driver-sha256".to_owned(),
                sha256,
            ];
            let flag = profiles::GENERATED_PROJECT_FLAG;
            if let Some(value) = rules.arg(flag) {
                argv.extend([flag.to_owned(), value.to_owned()]);
            }
            argv
        }
        Target::Stub => {
            let mut argv = vec![resolution.launcher.to_string_lossy().into_owned()];
            argv.extend(stub.map(|stub| stub.args.clone()).unwrap_or_default());
            argv.extend([
                "--resident-driver".to_owned(),
                driver,
                "--driver-sha256".to_owned(),
                sha256,
            ]);
            if let Some(kind) = resident.native() {
                argv.extend(["--resident-native".to_owned(), kind.engine_key().to_owned()]);
            }
            argv
        }
        Target::Real(ProducerName::ScipJava) => {
            let Driver::Java {
                build,
                exclude_tasks,
            } = resident
            else {
                bail!("invalid_request: no resident row");
            };
            java_argv(
                &resolution.launcher,
                build,
                server,
                exclude_tasks,
                memory_mib.saturating_mul(1024 * 1024),
            )?
        }
    };
    let mut env = batch.env;
    if resident.is_java() {
        // The server's builds run on a warm Gradle daemon, which batch runs forbid (#1547).
        env.remove("GRADLE_OPTS");
    }
    Ok(CommandSpec {
        argv,
        env,
        bin_links: Vec::new(),
    })
}

/// scip-java's resident command: the running `trellis` as `resident-java-driver`, with the
/// verified launcher, the build launcher, the server directory, the excluded tasks and the
/// approval's memory bound, which the driver applies to its Gradle daemons and its group together.
fn java_argv(
    launcher: &Path,
    build: &Path,
    server: &str,
    exclude_tasks: &[String],
    memory_bytes: u64,
) -> Result<Vec<String>> {
    let trellis = std::env::current_exe().context("resident: the running trellis")?;
    let mut argv = vec![
        trellis.to_string_lossy().into_owned(),
        super::java_driver::SUBCOMMAND.to_owned(),
        "--driver-sha256".to_owned(),
        super::java_driver::DRIVER_SHA256.to_owned(),
        "--launcher".to_owned(),
        launcher.to_string_lossy().into_owned(),
        "--build".to_owned(),
        build.to_string_lossy().into_owned(),
        "--server".to_owned(),
        server.to_owned(),
        "--memory-bytes".to_owned(),
        memory_bytes.to_string(),
    ];
    for task in exclude_tasks {
        argv.extend(["--exclude-task".to_owned(), task.clone()]);
    }
    Ok(argv)
}

/// The batch command's `pyrefly check` arguments, without the launcher, `check` and
/// `--report-scip <output>`: what Pyrefly's driver checks with (#1508). The driver writes its own
/// output, and takes the SCIP project name and version flags out itself.
pub fn pyrefly_check_args(batch: &[String]) -> Result<Vec<String>> {
    ensure!(
        batch.get(1).map(String::as_str) == Some("check"),
        "invalid_request: the Pyrefly batch command is not `pyrefly check`"
    );
    let mut out = Vec::new();
    let mut args = batch[2..].iter();
    let mut removed = false;
    while let Some(arg) = args.next() {
        if arg == "--report-scip" {
            ensure!(
                args.next().is_some(),
                "invalid_request: `--report-scip` without its output"
            );
            removed = true;
        } else if arg.starts_with("--report-scip=") {
            removed = true;
        } else {
            out.push(arg.clone());
        }
    }
    ensure!(
        removed,
        "invalid_request: the Pyrefly batch command writes no SCIP"
    );
    Ok(out)
}

/// The placeholder that stands for a server's directory when its key is computed.
pub const SERVER_PLACEHOLDER: &str = "{serverDir}";

/// What a scan of a server's build scripts found (#1651).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BuildScriptScan {
    /// Every build script run directory was read: the packages none of whose runs recorded
    /// their output, sorted, at most [`BUILD_SCAN_MAX_NAMES`] (empty when every one did).
    Complete(Vec<String>),
    /// The scan could not say: a directory could not be read, the target is not a real
    /// directory, the scan met [`BUILD_SCAN_MAX_ENTRIES`], or more packages than
    /// [`BUILD_SCAN_MAX_NAMES`] recorded no output.
    Incomplete,
}

impl BuildScriptScan {
    /// The run record's fields: `buildScriptsWithoutOutput` for a complete scan that named a
    /// package, or `buildScriptsScan: "incomplete"`.
    pub fn fields(self) -> (Option<Vec<String>>, Option<String>) {
        match self {
            Self::Complete(names) => ((!names.is_empty()).then_some(names), None),
            Self::Incomplete => (None, Some("incomplete".to_owned())),
        }
    }
}

/// The directory entries one scan reads at most: far above a real target's top levels and
/// build directories (a few thousand entries for a large workspace).
pub const BUILD_SCAN_MAX_ENTRIES: usize = 100_000;
/// The package names one note holds at most.
pub const BUILD_SCAN_MAX_NAMES: usize = 256;

/// The packages whose build script ran under `target`, a server's `CARGO_TARGET_DIR`, without
/// recording its output (#1651). Cargo writes a run's `output`, the lines the driver reads
/// `rerun-if-changed` paths from, only when the script succeeds; a run directory
/// (`<target>/[<triple>/]<profile>/build/<name>-<hash>/`, holding `out/` or
/// `invoked.timestamp`) without one is a script that failed. A package counts when none of its
/// run directories holds an output, as the driver reads them: the driver then takes every file
/// of the package for a build input.
///
/// Build scripts are the repository's code and may write anything under the target, so the
/// scan never follows a symbolic link it observes (a linked directory is not descended, a linked
/// `output` is not one), reads at most [`BUILD_SCAN_MAX_ENTRIES`] entries, and reports any
/// directory it could not read as [`BuildScriptScan::Incomplete`]. A target or `build`
/// directory that does not exist is empty. The scan is not atomic: a tree changed while it runs
/// can only make this diagnostic inaccurate or incomplete, never index data. Concurrent hostile
/// changes by a same-user process are outside T00.
pub fn build_scripts_without_output(target: &Path) -> BuildScriptScan {
    build_scripts_scan(target, BUILD_SCAN_MAX_ENTRIES)
}

/// [`build_scripts_without_output`] with an entry bound.
pub(crate) fn build_scripts_scan(target: &Path, max_entries: usize) -> BuildScriptScan {
    use std::io::ErrorKind::NotFound;
    /// Why the scan stopped short.
    struct Short;
    let real_dir = |path: &Path| -> Result<bool, Short> {
        match fs::symlink_metadata(path) {
            Ok(meta) => Ok(meta.file_type().is_dir()),
            Err(error) if error.kind() == NotFound => Ok(false),
            Err(_) => Err(Short),
        }
    };
    let real_file = |path: &Path| -> Result<bool, Short> {
        match fs::symlink_metadata(path) {
            Ok(meta) => Ok(meta.file_type().is_file()),
            Err(error) if error.kind() == NotFound => Ok(false),
            Err(_) => Err(Short),
        }
    };
    let mut left = max_entries;
    // The real subdirectories of `dir`, a real directory, by name.
    let mut dirs = |dir: &Path| -> Result<Vec<PathBuf>, Short> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == NotFound => return Ok(Vec::new()),
            Err(_) => return Err(Short),
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|_| Short)?;
            left = left.checked_sub(1).ok_or(Short)?;
            // `DirEntry::file_type` does not follow a symbolic link.
            if entry.file_type().map_err(|_| Short)?.is_dir() {
                found.push(entry.path());
            }
        }
        Ok(found)
    };
    let mut scan = || -> Result<Vec<String>, Short> {
        match fs::symlink_metadata(target) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Err(error) if error.kind() == NotFound => return Ok(Vec::new()),
            _ => return Err(Short),
        }
        let mut builds = Vec::new();
        for first in dirs(target)? {
            let build = first.join("build");
            if real_dir(&build)? {
                builds.push(build);
            }
            for second in dirs(&first)? {
                let build = second.join("build");
                if real_dir(&build)? {
                    builds.push(build);
                }
            }
        }
        let mut ran = BTreeSet::new();
        let mut recorded = BTreeSet::new();
        for build in builds {
            for dir in dirs(&build)? {
                let Some(name) = dir.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                let Some((package, hash)) = name.rsplit_once('-') else {
                    continue;
                };
                if hash.len() != 16 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    continue;
                }
                if real_file(&dir.join("output"))? {
                    recorded.insert(package.to_owned());
                } else if real_dir(&dir.join("out"))? || real_file(&dir.join("invoked.timestamp"))?
                {
                    ran.insert(package.to_owned());
                }
            }
        }
        let missing: Vec<String> = ran.difference(&recorded).cloned().collect();
        if missing.len() > BUILD_SCAN_MAX_NAMES {
            return Err(Short);
        }
        Ok(missing)
    };
    match scan() {
        Ok(missing) => BuildScriptScan::Complete(missing),
        Err(Short) => BuildScriptScan::Incomplete,
    }
}

/// Write the driver into a new server's directory, with the server's private `home/`, `tmp/`,
/// `out/` and `logs/`. Trellis writes these; nothing comes from the checkout. rust-analyzer's
/// driver is copied from its installed binary, and the copy must have the qualified hash, so
/// the server runs exactly the bytes the pin names.
pub fn prepare_dirs(server: &Path, driver: &Driver) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    for name in ["driver", "home", "tmp", "out", "logs"] {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(server.join(name))
            .with_context(|| format!("create {name}"))?;
    }
    let (mode, bytes) = match driver {
        // scip-java's driver is the running `trellis` (#1547): nothing is written.
        Driver::Java { .. } => return Ok(()),
        Driver::TypeScript => (0o600, DRIVER.to_vec()),
        Driver::Native { path, sha256, .. } => {
            let bytes = fs::read(path).context("resident: read the native driver")?;
            ensure!(
                hex::encode(Sha256::digest(&bytes)) == *sha256,
                "resident: driver hash mismatch"
            );
            (0o700, bytes)
        }
    };
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(server.join("driver").join(driver.file()))
        .context("create the resident driver")?;
    file.write_all(&bytes).context("write the resident driver")
}

// --- worktree.json ---

/// `worktree.json` of the server in `server`, if one was written.
pub fn read_manifest(server: &Path) -> Result<Option<ServerManifest>> {
    match fs::read(server.join("worktree.json")) {
        Ok(bytes) => Ok(Some(
            serde_json::from_slice(&bytes).context("producer_state_corrupt: worktree.json")?,
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context("read worktree.json"),
    }
}

/// Replace `worktree.json` atomically. Only the run holding the server's lease writes it.
pub fn write_manifest(server: &Path, manifest: &ServerManifest) -> Result<()> {
    let temporary = server.join("worktree.json.tmp");
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)
            .context("create worktree.json")?;
        file.write_all(&serde_json::to_vec(manifest)?)
            .context("write worktree.json")?;
    }
    fs::rename(&temporary, server.join("worktree.json")).context("replace worktree.json")
}

// --- Protocol ---

/// The server's stream ended or failed, as it does when the server is stopped (#1840). Every
/// other error is about what the server wrote.
#[derive(Debug)]
pub struct StreamEnded(&'static str);

impl std::fmt::Display for StreamEnded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for StreamEnded {}

/// One line of at most [`MAX_LINE`] bytes, without its newline. End of input, an oversized
/// line or one that is not UTF-8 is an error: the lease then fails.
pub fn read_line(reader: &mut dyn BufRead) -> Result<String> {
    let mut line = Vec::new();
    let read = reader
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut line)
        .context(StreamEnded("resident: read"))?;
    if read == 0 || (line.last() != Some(&b'\n') && line.len() <= MAX_LINE) {
        return Err(StreamEnded("resident: end of output").into());
    }
    ensure!(line.last() == Some(&b'\n'), "resident: line over 1 MiB");
    line.pop();
    String::from_utf8(line).map_err(|_| anyhow!("resident: line is not UTF-8"))
}

fn write_line(io: &mut ServerIo, value: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() < MAX_LINE, "resident: request over 1 MiB");
    bytes.push(b'\n');
    io.input
        .write_all(&bytes)
        .and_then(|()| io.input.flush())
        .context(StreamEnded("resident: write"))
}

/// The driver's ready line.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ready {
    pub v: u64,
    #[serde(rename = "type")]
    pub kind: String,
    pub driver_sha256: String,
    pub scip_typescript: String,
    pub typescript: String,
    pub node: String,
}

/// Check a ready line: the driver Trellis compiled in, the pinned scip-typescript version, and a
/// TypeScript version (recorded for the delta gate).
pub fn check_ready(line: &str, pinned_version: &str) -> Result<Ready> {
    let ready: Ready =
        serde_json::from_str(line).map_err(|_| anyhow!("resident: malformed ready line"))?;
    ensure!(
        ready.v == PROTOCOL && ready.kind == "ready",
        "resident: malformed ready line"
    );
    ensure!(
        ready.driver_sha256 == DRIVER_SHA256,
        "resident: driver hash mismatch"
    );
    ensure!(
        ready.scip_typescript == pinned_version,
        "resident: scip-typescript version mismatch"
    );
    ensure!(
        !ready.typescript.is_empty() && ready.typescript.len() <= 64,
        "resident: malformed ready line"
    );
    Ok(ready)
}

/// A native driver's ready line (#1419, #1508): `{v, type, driverSha256}` and the engine version
/// under the driver's key (`rustAnalyzer`, `pyrefly`), and nothing else.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeReady {
    pub driver_sha256: String,
    pub engine: String,
}

/// Check a native driver's ready line: the driver the run verified, built for the pinned
/// engine.
pub fn check_native_ready(
    line: &str,
    kind: NativeDriver,
    sha256: &str,
    pinned_version: &str,
) -> Result<NativeReady> {
    let malformed = || anyhow!("resident: malformed ready line");
    let value: Value = serde_json::from_str(line).map_err(|_| malformed())?;
    let object = value.as_object().ok_or_else(malformed)?;
    let key = kind.engine_key();
    // rust-analyzer's protocol 2 announces its sidecar format too (#1690 A2). A protocol-1
    // driver is never run against this reader (D5).
    let expansions = kind == NativeDriver::RustAnalyzer;
    let (protocol, fields) = if expansions {
        (EXPANSIONS_PROTOCOL, 5)
    } else {
        (PROTOCOL, 4)
    };
    ensure!(
        object.len() == fields
            && object.get("v") == Some(&json!(protocol))
            && object.get("type") == Some(&json!("ready"))
            && (!expansions || object.get("expansions") == Some(&json!(crate::expansions::FORMAT))),
        "resident: malformed ready line"
    );
    let text = |name: &str| object.get(name).and_then(Value::as_str).map(str::to_owned);
    let (Some(driver_sha256), Some(engine)) = (text("driverSha256"), text(key)) else {
        return Err(malformed());
    };
    ensure!(driver_sha256 == sha256, "resident: driver hash mismatch");
    ensure!(
        engine == pinned_version,
        "resident: {} version mismatch",
        kind.producer().0
    );
    Ok(NativeReady {
        driver_sha256,
        engine,
    })
}

/// Check scip-java's ready line (#1547): exactly `{v, type, driverSha256, scipJava}`, the driver
/// compiled into this `trellis`, loading the pinned scip-java.
pub fn check_java_ready(line: &str, pinned_version: &str) -> Result<()> {
    let malformed = || anyhow!("resident: malformed ready line");
    let value: Value = serde_json::from_str(line).map_err(|_| malformed())?;
    let object = value.as_object().ok_or_else(malformed)?;
    ensure!(
        object.len() == 4
            && object.get("v") == Some(&json!(PROTOCOL))
            && object.get("type") == Some(&json!("ready")),
        "resident: malformed ready line"
    );
    let text = |name: &str| object.get(name).and_then(Value::as_str);
    let (Some(sha256), Some(engine)) = (text("driverSha256"), text(super::java_driver::ENGINE_KEY))
    else {
        return Err(malformed());
    };
    ensure!(
        sha256 == super::java_driver::DRIVER_SHA256,
        "resident: driver hash mismatch"
    );
    ensure!(
        engine == pinned_version,
        "resident: scip-java version mismatch"
    );
    Ok(())
}

/// The resident row's ready handshake: one ready line, checked.
pub fn handshake(driver: &Driver, pinned_version: String) -> Handshake {
    let driver = driver.clone();
    Box::new(move |io: &mut ServerIo| {
        let line = read_line(&mut *io.output)?;
        match &driver {
            Driver::TypeScript => check_ready(&line, &pinned_version).map(drop),
            Driver::Native { kind, sha256, .. } => {
                check_native_ready(&line, *kind, sha256, &pinned_version).map(drop)
            }
            Driver::Java { .. } => check_java_ready(&line, &pinned_version),
        }
    })
}

/// What a use asks for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Op {
    Full,
    Delta {
        from: String,
        base: DeltaBase,
        /// The qualified TypeScript version, for scip-typescript's driver.
        typescript: Option<String>,
    },
}

/// The documents of the row's languages that a sync changed, added and deleted: the step since
/// the worktree's previous revision.
#[derive(Clone, Copy, Debug)]
pub struct Step<'a> {
    pub changed: &'a [String],
    pub added: &'a [String],
    pub deleted: &'a [String],
    /// Documents of other languages the step changed, added or deleted: a native driver asks
    /// for a new server when one is an input it loaded once (a build script's, a config).
    pub others: &'a [String],
}

/// One request: `id`, the revision the worktree holds, the run's project root URI (the
/// artifact's `Metadata.project_root`), the output under the server's `out/`, and the step's
/// documents, which a full emission re-reads as well (rust-analyzer's driver keeps the
/// worktree's text in memory).
pub fn request(id: &str, revision: &str, project_root: &str, op: &Op, step: Step<'_>) -> Value {
    request_in(PROTOCOL, id, revision, project_root, op, step)
}

/// [`request`] in `protocol`: protocol 2 also names the expansion sidecar (#1690 A2).
pub fn request_in(
    protocol: u64,
    id: &str,
    revision: &str,
    project_root: &str,
    op: &Op,
    step: Step<'_>,
) -> Value {
    let mut value = json!({
        "v": protocol,
        "id": id,
        "revision": revision,
        "projectRoot": project_root,
        "output": output_path(id),
        "changed": step.changed,
        "added": step.added,
        "deleted": step.deleted,
        "others": step.others,
    });
    if protocol == EXPANSIONS_PROTOCOL {
        value["expansions"] = json!(expansions_path(id));
    }
    match op {
        Op::Full => value["op"] = json!("full"),
        Op::Delta {
            from,
            base,
            typescript,
        } => {
            value["op"] = json!("delta");
            value["from"] = json!(from);
            value["base"] = json!(base.base_source_revision);
            if let Some(typescript) = typescript {
                value["typescript"] = json!(typescript);
            }
        }
    }
    value
}

/// The in-band cancel of request `id` (A2).
pub fn cancel_request(id: &str) -> Value {
    cancel_request_in(PROTOCOL, id)
}

/// [`cancel_request`] in `protocol`.
pub fn cancel_request_in(protocol: u64, id: &str) -> Value {
    json!({"v": protocol, "op": "cancel", "id": id})
}

/// A use's output, relative to the server directory.
pub fn output_path(id: &str) -> String {
    format!("out/{id}.scip")
}

/// A protocol-2 use's expansion sidecar, relative to the server directory (#1690 A2).
pub fn expansions_path(id: &str) -> String {
    format!("out/{id}.rax.json")
}

/// The sidecar a protocol-2 driver says it wrote: its length and SHA-256 (#1690 A2).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Echo {
    pub bytes: u64,
    pub sha256: String,
}

/// How a use ended, as the driver replied. `engine` is the analysis engine's version the
/// driver loaded: TypeScript's, rust-analyzer's or Pyrefly's. `documents` are the echoed hashes
/// of the texts the driver analysed, by path: a native driver always sends them,
/// scip-typescript's none.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Reply {
    /// A full emission: asked for, or escalated from a delta for `reason`.
    Full {
        reason: Option<String>,
        engine: String,
        documents: Option<Vec<(String, String)>>,
        /// A protocol-2 driver's sidecar (#1690).
        expansions: Option<Echo>,
    },
    /// A closed delta: `reemitted` documents' output can differ from the base's; `emitted` are
    /// the ones the artifact holds.
    Delta {
        engine: String,
        reemitted: BTreeSet<String>,
        emitted: BTreeSet<String>,
        documents: Option<Vec<(String, String)>>,
        /// A protocol-2 driver's sidecar (#1690).
        expansions: Option<Echo>,
    },
    /// The driver is not at the `from` revision: the run asks for a full emission instead.
    StateMismatch,
    /// The use was cancelled in band (A2); the driver is at `revision`, or knows no emission.
    Cancelled { revision: Option<String> },
    /// A native driver: the step changes an input the driver loaded once (rust-analyzer's build
    /// scripts and proc macros, #1419; Pyrefly's configs and installed packages, #1508), so a
    /// new server must load it. The driver applied nothing.
    Reload { reason: String },
    /// scip-java's driver: the project's build failed (a compile error, or another build holding
    /// the checkout's Gradle locks: `build_tool_busy`). The server stays warm and holds no
    /// emission (#1547).
    BuildFailed { reason: String, tail: Vec<String> },
    /// scip-java's driver: the use broke a run bound (today the artifact bound: the aggregate it
    /// would read is larger). The run ends with that typed limit; the server holds no emission.
    LimitExceeded { limit: &'static str },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EchoedDocument {
    path: String,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawReply {
    v: u64,
    id: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    mode: Option<String>,
    reason: Option<String>,
    typescript: Option<String>,
    rust_analyzer: Option<String>,
    pyrefly: Option<String>,
    scip_java: Option<String>,
    tail: Option<Vec<String>>,
    limit: Option<String>,
    reemitted: Option<Vec<String>>,
    emitted: Option<Vec<String>>,
    documents: Option<Vec<EchoedDocument>>,
    expansions: Option<Echo>,
    revision: Option<Value>,
    code: Option<String>,
    message: Option<String>,
}

/// Parse a reply to request `id`. An `error` reply, a reply to another request, and anything
/// malformed are errors; the lease then fails.
pub fn parse_reply(line: &str, id: &str) -> Result<Reply> {
    parse_reply_in(PROTOCOL, line, id)
}

/// [`parse_reply`] in `protocol`: a protocol-2 `done` reply carries its sidecar's echo, and
/// only it does (#1690 A2).
pub fn parse_reply_in(protocol: u64, line: &str, id: &str) -> Result<Reply> {
    let raw: RawReply =
        serde_json::from_str(line).map_err(|_| anyhow!("resident: malformed reply"))?;
    ensure!(raw.v == protocol, "resident: malformed reply");
    // Only a protocol-2 `done` reply may echo a sidecar. One without its echo parses, so the
    // run refuses the use as `extension_invalid` and falls back once (#1690 B2).
    let expansions = raw.expansions;
    let echoes = protocol == EXPANSIONS_PROTOCOL && raw.kind == "done";
    ensure!(expansions.is_none() || echoes, "resident: malformed reply");
    if raw.kind == "error" {
        let code: String = raw
            .code
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(32)
            .collect();
        let _ = raw.message;
        bail!("resident: driver error ({code})");
    }
    ensure!(
        raw.id.as_deref() == Some(id),
        "resident: reply to another request"
    );
    let engine = raw
        .typescript
        .or(raw.rust_analyzer)
        .or(raw.pyrefly)
        .or(raw.scip_java)
        .unwrap_or_default();
    let documents = raw.documents.map(|documents| {
        documents
            .into_iter()
            .map(|document| (document.path, document.sha256))
            .collect()
    });
    match (raw.kind.as_str(), raw.mode.as_deref()) {
        ("stateMismatch", None) => Ok(Reply::StateMismatch),
        ("reload", None) => Ok(Reply::Reload {
            reason: raw
                .reason
                .map(|reason| reason.chars().take(128).collect())
                .unwrap_or_default(),
        }),
        ("buildFailed", None) => Ok(Reply::BuildFailed {
            reason: match raw.reason.as_deref() {
                Some(super::failure::BUILD_TOOL_BUSY) => super::failure::BUILD_TOOL_BUSY.to_owned(),
                _ => "build_failed".to_owned(),
            },
            // The build's last lines, bounded as a run's output tail is.
            tail: raw
                .tail
                .unwrap_or_default()
                .into_iter()
                .take(20)
                .map(|line| line.chars().take(512).collect())
                .collect(),
        }),
        ("limitExceeded", None) => match raw.limit.as_deref() {
            Some("producer artifact bytes") => Ok(Reply::LimitExceeded {
                limit: "producer artifact bytes",
            }),
            _ => bail!("resident: malformed reply"),
        },
        ("cancelled", None) => Ok(Reply::Cancelled {
            revision: raw
                .revision
                .and_then(|revision| revision.as_str().map(str::to_owned)),
        }),
        ("done", Some("full")) => Ok(Reply::Full {
            reason: raw.reason.map(|reason| reason.chars().take(64).collect()),
            engine,
            documents,
            expansions,
        }),
        ("done", Some("delta")) => {
            let (Some(reemitted), Some(emitted)) = (raw.reemitted, raw.emitted) else {
                bail!("resident: malformed reply");
            };
            let reemitted: BTreeSet<String> = reemitted.into_iter().collect();
            let emitted: BTreeSet<String> = emitted.into_iter().collect();
            ensure!(
                !emitted.is_empty() && emitted.is_subset(&reemitted),
                "resident: malformed reply"
            );
            Ok(Reply::Delta {
                engine,
                reemitted,
                emitted,
                documents,
                expansions,
            })
        }
        _ => bail!("resident: malformed reply"),
    }
}

/// Send one request and read its reply.
pub fn exchange(io: &mut ServerIo, id: &str, request: &Value) -> Result<Reply> {
    send(io, request)?;
    let line = read_line(&mut *io.output)?;
    parse_reply(&line, id)
}

/// Write one protocol line to the server.
pub fn send(io: &mut ServerIo, request: &Value) -> Result<()> {
    write_line(io, request)
}

/// Write the in-band cancel of request `id` (A2).
pub fn send_cancel(input: &mut (dyn Write + Send), id: &str, protocol: u64) -> Result<()> {
    let mut bytes = serde_json::to_vec(&cancel_request_in(protocol, id))?;
    bytes.push(b'\n');
    input
        .write_all(&bytes)
        .and_then(|()| input.flush())
        .context(StreamEnded("resident: write"))
}

/// Read the reply to request `id`.
pub fn receive(output: &mut dyn BufRead, id: &str, protocol: u64) -> Result<Reply> {
    let line = read_line(output)?;
    parse_reply_in(protocol, &line, id)
}

/// Check a native driver's echoed hashes: the reply has them, they cover every document of the
/// artifact (`emitted`), and every text the driver analysed is the captured revision's, as the
/// worktree manifest records it (#1419 design §3). Anything else fails the lease.
pub fn check_documents(
    documents: Option<&[(String, String)]>,
    emitted: &BTreeSet<String>,
    manifest: &ServerManifest,
) -> Result<()> {
    let documents = documents.ok_or_else(|| anyhow!("resident: no analysed-text echo"))?;
    for (path, sha256) in documents {
        ensure!(
            manifest
                .documents
                .get(path)
                .is_some_and(|(_, captured)| captured == sha256),
            "resident: analysed text differs from the captured revision"
        );
    }
    let echoed: BTreeSet<&str> = documents.iter().map(|(path, _)| path.as_str()).collect();
    ensure!(
        emitted.iter().all(|path| echoed.contains(path.as_str())),
        "resident: emitted document without an echo"
    );
    Ok(())
}

/// The typed error class of a protocol-2 use whose sidecar is not accepted (#1690 B2): the run
/// falls back to its batch command once, as for any resident failure.
pub const EXTENSION_INVALID: &str = "extension_invalid";

/// The texts a resident use analysed, by their echo: the hash the driver echoed for each, and
/// the text in the server's worktree, read only when it still has that hash.
struct EchoedTexts<'a> {
    worktree: PathBuf,
    echoed: std::collections::BTreeMap<&'a str, &'a str>,
}

impl crate::expansions::Documents for EchoedTexts<'_> {
    fn hash(&mut self, path: &str) -> Result<Option<String>> {
        Ok(self.echoed.get(path).map(|sha| (*sha).to_owned()))
    }

    fn text(&mut self, path: &str) -> Result<Vec<u8>> {
        let bytes = super::batch::read_bounded(
            &self.worktree.join(path),
            crate::semantic_batch::BatchLimits::PRODUCTION.artifact_bytes,
        )
        .context("resident: read an analysed text")?;
        ensure!(
            self.echoed.get(path).copied() == Some(hex::encode(Sha256::digest(&bytes)).as_str()),
            "resident: analysed text changed"
        );
        Ok(bytes)
    }
}

/// Read and validate the sidecar a protocol-2 use wrote beside `scip`, its artifact, under the
/// server directory `server` (#1690 B2, point 1): the bytes the driver echoed, within what the
/// run's expansion budget has left, describing exactly that artifact's documents at the texts
/// it echoed. On success the budget keeps the sidecar's bytes and records charged, and the
/// validated handoff is the proof that the part is resident (B1a). A sidecar that is missing,
/// has no echo, differs from its echo or fails validation is [`EXTENSION_INVALID`]; one over
/// what is left is `limit_exceeded`. A refused sidecar charges nothing.
pub fn check_expansions(
    server: &Path,
    id: &str,
    echo: Option<&Echo>,
    scip: &[u8],
    documents: Option<&[(String, String)]>,
    budget: &mut crate::expansions::Budget,
) -> Result<crate::expansions::ValidatedSidecar> {
    let invalid = |detail: &str| anyhow!("{EXTENSION_INVALID}: {detail}");
    let path = server.join(expansions_path(id));
    let read = (|| {
        let echo = echo.ok_or_else(|| invalid("no echo"))?;
        if echo.bytes > budget.bytes {
            return Err(anyhow!("limit_exceeded: extension bytes"));
        }
        let bytes =
            super::batch::read_bounded(&path, echo.bytes).map_err(|_| invalid("unreadable"))?;
        if bytes.len() as u64 != echo.bytes || hex::encode(Sha256::digest(&bytes)) != echo.sha256 {
            return Err(invalid("echo mismatch"));
        }
        Ok(bytes)
    })();
    let _ = fs::remove_file(&path);
    let bytes = read?;
    let mut texts = EchoedTexts {
        worktree: server.join("worktree"),
        echoed: documents
            .unwrap_or_default()
            .iter()
            .map(|(path, sha)| (path.as_str(), sha.as_str()))
            .collect(),
    };
    match crate::expansions::validate_driver(scip, bytes, &mut texts, budget) {
        Ok(validated) => Ok(validated),
        Err(crate::expansions::Failure::Fault(error)) => Err(error),
        Err(crate::expansions::Failure::Limit(limit)) => Err(anyhow!("limit_exceeded: {limit}")),
        Err(failure) => Err(invalid(&failure.to_string())),
    }
}

// --- Mode ---

/// The base of the producer's selection at the head, as a use's mode decision sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectedBase {
    pub descriptor_sha256: String,
    pub descriptor: Descriptor,
    /// The settings digest of the run that wrote it, from its run record.
    pub settings_sha256: Option<String>,
}

/// What this run would write: its producer, trust profile, runtime (driver entry included),
/// settings and captured components.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ours {
    pub pin: PinnedProducer,
    pub trust: TrustProfile,
    pub runtime: Vec<GenerationRuntime>,
    pub settings_sha256: String,
    pub components: DescriptorComponents,
    pub source_set_id: String,
    /// This run's driver writes an expansion sidecar (#1690): a base without one cannot serve
    /// its delta.
    pub expansions: bool,
}

/// Everything a use's mode depends on (design §4).
#[derive(Clone, Debug)]
pub struct ModeFacts<'a> {
    /// The pin's delta mode is qualified for this driver; the engine version it names, then
    /// (TypeScript's, rust-analyzer's or Pyrefly's).
    pub qualified: Option<&'a str>,
    /// The automatic owner asked for a full reconciliation run.
    pub full_requested: bool,
    /// The revision of the driver's last completed emission.
    pub emitted: Option<&'a str>,
    /// A non-document input changed since that emission.
    pub inputs_changed: bool,
    pub base: Option<&'a SelectedBase>,
    pub ours: &'a Ours,
}

/// A delta on `base` from the driver's revision, or a full emission for a reason.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Mode {
    Full(&'static str),
    Delta {
        from: String,
        base: DeltaBase,
        engine: String,
    },
}

fn trust_of(trust: TrustProfile) -> GenerationTrust {
    match trust {
        TrustProfile::Restricted => GenerationTrust::Restricted,
        TrustProfile::Trusted => GenerationTrust::Trusted,
    }
}

/// The mode of one use. A delta is asked for only when every condition holds: a qualified pin,
/// no reconciliation due, a driver that has emitted, unchanged non-document inputs, and a full
/// selected base of the identical producer, trust profile, runtime and settings whose captured
/// components equal this run's. Otherwise the use is full.
pub fn decide(facts: &ModeFacts<'_>) -> Mode {
    let Some(engine) = facts.qualified else {
        return Mode::Full("not qualified");
    };
    if facts.full_requested {
        return Mode::Full("reconciliation");
    }
    let Some(from) = facts.emitted else {
        return Mode::Full("first use");
    };
    if facts.inputs_changed {
        return Mode::Full("inputs changed");
    }
    let Some(base) = facts.base else {
        return Mode::Full("no base");
    };
    let descriptor = &base.descriptor;
    let ours = facts.ours;
    let same_identity = descriptor.delta.is_none()
        && descriptor.producer.name == ours.pin.name
        && descriptor.producer.version == ours.pin.version
        && descriptor.producer.executable_hash == ours.pin.executable_hash
        && descriptor.trust_origin == ours.pin.trust_origin
        && descriptor.profile_id == ours.pin.profile_id
        && descriptor.generation.as_ref().is_some_and(|generation| {
            generation.trust_profile == Some(trust_of(ours.trust))
                && generation.runtime == ours.runtime
        })
        && base.settings_sha256.as_deref() == Some(ours.settings_sha256.as_str());
    if !same_identity {
        return Mode::Full("base identity");
    }
    if descriptor.components != ours.components || descriptor.source_set.id != ours.source_set_id {
        return Mode::Full("base components");
    }
    // A delta's inherited documents take the base's stored sidecar entries (#1690 B3).
    if ours.expansions && descriptor.extensions.is_none() {
        return Mode::Full("base has no expansions");
    }
    Mode::Delta {
        from: from.to_owned(),
        base: DeltaBase {
            base_descriptor_sha256: base.descriptor_sha256.clone(),
            base_source_revision: descriptor.source_revision.clone(),
        },
        engine: engine.to_owned(),
    }
}

/// Check a delta reply against the request: every re-emitted document is a document of a
/// requested language at the run's revision, and the driver loaded the qualified engine.
pub fn check_delta(
    reemitted: &BTreeSet<String>,
    requested: &BTreeSet<String>,
    engine: &str,
    qualified: &str,
) -> Result<()> {
    ensure!(engine == qualified, "resident: delta from another engine");
    ensure!(
        reemitted.is_subset(requested),
        "resident: re-emitted document outside the request"
    );
    Ok(())
}

/// The diagnostics of a resident scip-java build that failed (#1547): its last lines (Gradle's
/// combined output) stand in for a producer's stderr tail, so the run's failure summary carries
/// them as its `stderrLines` and gives the reason a batch run's would, `build_tool_busy`
/// included (#1528).
pub fn build_failure_diagnostics(tail: &[String]) -> super::Diagnostics {
    super::Diagnostics {
        exit: super::ExitReport {
            code: Some(1),
            ..super::ExitReport::default()
        },
        memory_enforcement: "sampled".to_owned(),
        stderr_tail: tail.join("\n"),
        ..super::Diagnostics::default()
    }
}

/// scip-java's re-emitted documents without the generated sources it aggregated (#1547): a
/// document the request does not hold is dropped when it is under a build output directory
/// (`dirs`, #1510 item 7), as batch writing drops it from the artifact; any other one fails the
/// use.
pub fn requested_only(
    reemitted: &BTreeSet<String>,
    requested: &BTreeSet<String>,
    dirs: &[String],
) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for path in reemitted {
        if requested.contains(path) {
            out.insert(path.clone());
        } else {
            ensure!(
                super::batch::under_build_output(path, dirs),
                "resident: re-emitted document outside the request"
            );
        }
    }
    Ok(out)
}

/// The run record's note for a use: `resident: delta`, `resident: full` or
/// `resident: full (<reason>)`.
pub fn note(reply: &Reply, asked: &Mode) -> String {
    match (reply, asked) {
        (Reply::Delta { .. }, _) => "resident: delta".to_owned(),
        (
            Reply::Full {
                reason: Some(reason),
                ..
            },
            _,
        ) => format!("resident: full (escalated: {reason})"),
        (_, Mode::Full(reason)) => format!("resident: full ({reason})"),
        _ => "resident: full".to_owned(),
    }
}

/// Whether the run record's `resident` note says the server served the run ([`note`], and a
/// step for nested roots only): any other note is why the batch command ran instead.
pub fn served(note: &str) -> bool {
    note.starts_with("resident: delta") || note.starts_with("resident: full")
}

#[cfg(test)]
#[path = "resident_use_tests.rs"]
mod tests;
