//! `trellis producer doctor` (#880). Read-only: for each producer it reports the state that
//! `producer plan` verification finds, through the same declared environment and
//! [`detect::resolve`], the prerequisites, and the pinned install command for one that is not
//! ready. Every check is a file read or a hash; nothing here executes anything, and nothing
//! here installs. `ready` therefore means a plan for the producer will verify. The CLI
//! provides the probes for Node and for the `bash` a trusted scip-java Maven build would run
//! (#1755).

use super::detect::{self, Declared, UnavailableKind};
use super::profiles::{self, Target};
use super::{ProducerName, TrustProfile};
use serde::Serialize;
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

/// What works with no producer installed.
pub const NATIVE_ONLY: &str = "Without producers, Trellis indexes every language with native \
     (syntax) evidence only: symbols, written calls and references. Producers are optional and \
     add semantic evidence, such as resolved call targets.";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Ready,
    Missing,
    WrongVersion,
    Unverifiable,
    PrerequisiteMissing,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Missing => "missing",
            Self::WrongVersion => "wrongVersion",
            Self::Unverifiable => "unverifiable",
            Self::PrerequisiteMissing => "prerequisiteMissing",
        }
    }
}

/// A runtime or tool a producer needs, and whether the declared environment has it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Prerequisite {
    pub name: String,
    pub present: bool,
    /// `run` (a plan or run needs it), `install` (the pinned install command needs it),
    /// `restrictedRun`, `residentRun` (the resident driver needs it, #1417), or
    /// `residentDelta` (resident delta runs need it; without it the batch command runs,
    /// #1419).
    pub needed_for: Vec<&'static str>,
    pub detail: String,
}

/// One producer's doctor entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProducerReport {
    pub name: &'static str,
    pub languages: &'static [&'static str],
    /// Whether the checkout has sources in one of `languages`; `true` when they are unknown.
    pub relevant: bool,
    /// The profile this check stands for: `restricted`, or `trusted` for rust-analyzer, which
    /// only runs trusted.
    pub trust_profile: TrustProfile,
    pub state: State,
    pub pinned: String,
    /// The version found, for `wrongVersion`.
    pub found: Option<String>,
    /// Why the producer is not ready.
    pub reason: Option<String>,
    /// The pinned install command, for a producer that is not ready.
    pub install_command: Option<String>,
    /// What to do next when the reason alone does not say, for example a launcher installed
    /// outside the declared `PATH`.
    pub hint: Option<String>,
    pub prerequisites: Vec<Prerequisite>,
    /// The low-coverage warning of the producer's newest imported run in this checkout
    /// (#1511), or `null`.
    pub coverage_warning: Option<String>,
    /// A typed warning about running this producer, or `null`.
    pub build_warning: Option<Diagnostic>,
}

/// The whole doctor reply.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub workspace: Option<String>,
    /// Why the checkout could not be resolved, for example an explicit `--workspace` that is
    /// missing or unreadable. Doctor still reports every producer.
    pub workspace_error: Option<Diagnostic>,
    /// Why the declared environment is invalid, for example `HOME` unset. No producer can
    /// be checked then, so `producers` is empty.
    pub environment_error: Option<Diagnostic>,
    /// Languages with sources in the checkout, as an index capture would admit them.
    pub languages: Option<Vec<&'static str>>,
    pub languages_error: Option<String>,
    pub native_evidence: &'static str,
    pub producers: Vec<ProducerReport>,
}

/// A typed failure doctor reports instead of exiting non-zero.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
}

pub const WORKSPACE_UNAVAILABLE: &str = "workspace_unavailable";
/// A trusted scip-java Maven build of the checkout would run scip-java 0.14.2's javac wrapper
/// under a bash older than 4, where it stops with `LAUNCHER_ARGS[@]: unbound variable`
/// (scip-code/scip-java#987, #1755).
pub const SCIP_JAVA_BASH_UNSUPPORTED: &str = "scip_java_bash_unsupported";
pub const ENVIRONMENT_INVALID: &str = "environment_invalid";

/// What `producer install` runs for a producer, and nothing else.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InstallCommand {
    /// A pinned command: the argv, run as is.
    Run { argv: Vec<String> },
    /// A pinned release archive (#1506).
    Release(ReleaseInstall),
    /// A pinned release launcher (#1510).
    Download(DownloadInstall),
}

/// A pinned release launcher (#1510): `curl` fetches `url` over https, and the file is made
/// executable and moved to `destination` only when its SHA-256 is `sha256`. A mismatch
/// installs nothing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadInstall {
    pub url: String,
    pub sha256: String,
    pub destination: PathBuf,
}

/// A pinned release archive holding one executable (#1506): `curl` fetches `url`, `tar`
/// extracts `member`, whose SHA-256 must equal the host target's pin before it is moved to
/// `destination`. A mismatch installs nothing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseInstall {
    pub url: String,
    pub member: &'static str,
    pub sha256: String,
    pub destination: PathBuf,
}

impl InstallCommand {
    pub fn display(&self) -> String {
        match self {
            Self::Run { argv } => argv.join(" "),
            Self::Release(release) => format!(
                "curl {url}, then install its {member} at {destination} once its sha256 is {sha256}",
                url = release.url,
                member = release.member,
                destination = release.destination.display(),
                sha256 = release.sha256,
            ),
            Self::Download(download) => format!(
                "curl {url}, then install it at {destination} once its sha256 is {sha256}",
                url = download.url,
                destination = download.destination.display(),
                sha256 = download.sha256,
            ),
        }
    }

    /// The file the command writes: the one a run command names with `-o`, or a release's or
    /// download's destination.
    pub fn output(&self) -> Option<&Path> {
        match self {
            Self::Run { argv } => {
                let at = argv.iter().position(|arg| arg == "-o")?;
                argv.get(at + 1).map(Path::new)
            }
            Self::Release(release) => Some(&release.destination),
            Self::Download(download) => Some(&download.destination),
        }
    }
}

/// The tool each producer's pinned install command runs.
fn install_tool(producer: ProducerName) -> &'static str {
    match producer {
        ProducerName::ScipTypescript => "npm",
        ProducerName::ScipJava | ProducerName::Pyrefly => "curl",
        ProducerName::RustAnalyzer => "rustup",
    }
}

/// The release asset name of each target Pyrefly publishes a binary for.
fn pyrefly_asset(target: &str) -> Option<&'static str> {
    match target {
        "aarch64-apple-darwin" => Some("macos-arm64"),
        "x86_64-apple-darwin" => Some("macos-x86_64"),
        "aarch64-unknown-linux-gnu" => Some("linux-arm64"),
        "x86_64-unknown-linux-gnu" => Some("linux-x86_64"),
        _ => None,
    }
}

/// Pyrefly's release install for `target`: the reference row's `installMethod` is the release
/// URL with `{asset}` for the target's asset, and it must be an `https` URL of a `.tar.gz` that
/// names the pinned version. The binary goes to `~/.local/bin/pyrefly`, and must have the hash
/// pinned for `target`; a target with no pin has no install.
pub fn pyrefly_release(home: &Path, target: &str) -> Option<ReleaseInstall> {
    let pin = Target::Real(ProducerName::Pyrefly).pin()?;
    let target_pin = pin.target_pin(target)?;
    let template = crate::scip_admission::reference_install_method(ProducerName::Pyrefly.as_str())?;
    let url = template.replace("{asset}", pyrefly_asset(target)?);
    (url.starts_with("https://")
        && url.ends_with(".tar.gz")
        && url.contains(&format!("/{}/", pin.version))
        && !url.contains(char::is_whitespace))
    .then(|| ReleaseInstall {
        url,
        member: "pyrefly",
        sha256: target_pin.executable_hash.clone(),
        destination: home.join(".local/bin/pyrefly"),
    })
}

/// scip-java's release launcher install (#1510): the reference row's `installMethod` is the
/// `https` URL of the launcher upstream publishes, and the pin's hash is the launcher's. It goes
/// to `~/.local/bin/scip-java`. The pinned version text is what the launcher reports
/// (`0.0.0-SNAPSHOT`), so the URL, not the version, names the release.
pub fn scip_java_download(home: &Path) -> Option<DownloadInstall> {
    let pin = Target::Real(ProducerName::ScipJava).pin()?;
    let url = crate::scip_admission::reference_install_method(ProducerName::ScipJava.as_str())?;
    (url.starts_with("https://") && !url.contains(char::is_whitespace)).then(|| DownloadInstall {
        url: url.to_owned(),
        sha256: pin.executable_hash.clone(),
        destination: home.join(".local/bin/scip-java"),
    })
}

/// The pinned install command for `producer`. scip-typescript runs the reference profile row's
/// `installMethod`, split on whitespace, with a leading `~` of an argument expanded to the
/// declared `home` (no shell is involved). The rust-analyzer row records the component and
/// toolchain in prose, so its command adds the component to the pinned toolchain, as the
/// provisioning table says. Pyrefly installs the host target's release binary
/// ([`pyrefly_release`]), and scip-java its release launcher ([`scip_java_download`]).
pub fn pinned_install(producer: ProducerName, home: &Path) -> Option<InstallCommand> {
    if producer == ProducerName::Pyrefly {
        return pyrefly_release(home, &crate::scip_admission::host_target())
            .map(InstallCommand::Release);
    }
    if producer == ProducerName::ScipJava {
        return scip_java_download(home).map(InstallCommand::Download);
    }
    let pin = Target::Real(producer).pin()?;
    let argv: Vec<String> = match producer {
        ProducerName::RustAnalyzer => [
            "rustup",
            "component",
            "add",
            "rust-analyzer",
            "--toolchain",
            detect::rustup_toolchain(&pin),
        ]
        .map(str::to_owned)
        .to_vec(),
        _ => crate::scip_admission::reference_install_method(producer.as_str())?
            .split_whitespace()
            .map(|arg| match arg.strip_prefix("~/") {
                Some(rest) => home.join(rest).to_string_lossy().into_owned(),
                None if arg == "~" => home.to_string_lossy().into_owned(),
                None => arg.to_owned(),
            })
            .collect(),
    };
    // A row whose method is not a command for the expected tool, or does not name the pin,
    // has no install command.
    let version = detect::rustup_toolchain(&pin);
    (argv.first().map(String::as_str) == Some(install_tool(producer))
        && argv.iter().any(|arg| arg.ends_with(version)))
    .then_some(InstallCommand::Run { argv })
}

/// The first declared `PATH` directory's executable `name`, as resolution finds it.
pub fn on_path(name: &str, declared: &Declared) -> Option<PathBuf> {
    detect::find_on_path(name, &declared.path_dirs).map(|dir| dir.join(name))
}

fn rust_toolchain_dir(declared: &Declared) -> Option<PathBuf> {
    let pin = Target::Real(ProducerName::RustAnalyzer).pin()?;
    Some(declared.rustup_home.join("toolchains").join(format!(
        "{}-{}",
        detect::rustup_toolchain(&pin),
        crate::scip_admission::host_target()
    )))
}

fn tool(name: &str, needed_for: Vec<&'static str>, declared: &Declared) -> Prerequisite {
    let found = on_path(name, declared);
    Prerequisite {
        name: name.to_owned(),
        present: found.is_some(),
        needed_for,
        detail: match found {
            Some(path) => path.display().to_string(),
            None => format!("no {name} on the declared PATH"),
        },
    }
}

fn prerequisites(producer: ProducerName, declared: &Declared) -> Vec<Prerequisite> {
    match producer {
        ProducerName::ScipTypescript => vec![
            tool("node", vec!["run", "install"], declared),
            tool("npm", vec!["install"], declared),
        ],
        // One native executable: nothing to run it, and a release archive to install it. GNU
        // tar runs `gzip` from the PATH to read a `.tar.gz`.
        ProducerName::Pyrefly => vec![
            tool(install_tool(producer), vec!["install"], declared),
            tool("tar", vec!["install"], declared),
            tool("gzip", vec!["install"], declared),
        ],
        ProducerName::ScipJava => {
            // The JDK a plan without a project toolchain selects (#1510).
            let jdk = detect::select_jdk(declared, None);
            vec![
                Prerequisite {
                    name: "JDK".to_owned(),
                    present: jdk.is_ok(),
                    needed_for: vec!["run"],
                    detail: match jdk {
                        Ok(jdk) => jdk.home.display().to_string(),
                        Err(error) => error.0,
                    },
                },
                tool(install_tool(producer), vec!["install"], declared),
            ]
        }
        ProducerName::RustAnalyzer => {
            let toolchain = rust_toolchain_dir(declared);
            let present = toolchain.as_deref().is_some_and(Path::is_dir);
            vec![
                tool("rustup", vec!["run", "install"], declared),
                Prerequisite {
                    name: "rust toolchain".to_owned(),
                    present,
                    needed_for: vec!["run", "install"],
                    detail: match toolchain {
                        Some(dir) if present => dir.display().to_string(),
                        Some(dir) => format!("no toolchain at {}", dir.display()),
                        None => "rust-analyzer is not pinned".to_owned(),
                    },
                },
            ]
        }
    }
}

/// The pinned package's internal modules the resident driver loads (#1417): FileIndexer,
/// Packages, Input, scip and parseHumanByteSizeIntoNumber under `dist/src`, and the TypeScript
/// the package resolves. A file check only; nothing is loaded.
pub const DRIVER_MODULES: [&str; 6] = [
    "dist/src/main.js",
    "dist/src/FileIndexer.js",
    "dist/src/Packages.js",
    "dist/src/Input.js",
    "dist/src/scip.js",
    "dist/src/parseHumanByteSizeIntoNumber.js",
];

fn resident_driver_modules(
    producer: ProducerName,
    resolution: &detect::Resolution,
) -> Option<Prerequisite> {
    if producer != ProducerName::ScipTypescript {
        return None;
    }
    let package = detect::scip_typescript_package(&resolution.launcher);
    let missing: Vec<String> = match &package {
        None => vec!["package.json".to_owned()],
        Some(dir) => DRIVER_MODULES
            .iter()
            .filter(|module| !dir.join(module).is_file())
            .map(|module| (*module).to_owned())
            .chain(
                // main.js requires `typescript` from the package, as Node resolves it.
                dir.ancestors()
                    .all(|at| !at.join("node_modules/typescript/package.json").is_file())
                    .then(|| "node_modules/typescript".to_owned()),
            )
            .collect(),
    };
    Some(Prerequisite {
        name: "scip-typescript resident driver modules".to_owned(),
        present: missing.is_empty(),
        needed_for: vec!["residentRun"],
        detail: if missing.is_empty() {
            "the pinned package's FileIndexer, Packages, Input, scip and TypeScript modules"
                .to_owned()
        } else {
            format!("the pinned package lacks {}", missing.join(", "))
        },
    })
}

/// A native resident driver (rust-analyzer's, #1419; Pyrefly's, #1508): its released binary
/// beside `trellis`, qualified for the pin on this target. Without it automatic runs keep the
/// batch command, so its absence does not change the producer's state.
fn native_resident_driver(producer: ProducerName) -> Option<Prerequisite> {
    let driver = detect::NativeDriver::of(producer)?;
    let pin = Target::Real(producer).pin()?;
    let (name, batch) = driver.producer();
    let file = driver.file();
    let (present, detail) = match detect::native_resident_driver(driver, &pin) {
        Ok(_) => (
            true,
            format!("a qualified {file} is installed beside trellis"),
        ),
        Err(note) => (
            false,
            format!(
                "{note}: automatic runs use `{batch}`; resident deltas need the released {file} beside trellis, qualified for this pin and target"
            ),
        ),
    };
    Some(Prerequisite {
        name: format!("{name} resident driver"),
        present,
        needed_for: vec!["residentDelta"],
        detail,
    })
}

/// The trust profile a doctor check stands for: the default `restricted`, unless the
/// producer has no restricted row.
fn check_profile(target: Target) -> TrustProfile {
    match profiles::row(target, TrustProfile::Restricted) {
        Ok(_) => TrustProfile::Restricted,
        Err(_) => TrustProfile::Trusted,
    }
}

/// The doctor entry for one producer, with `relevant` set.
pub fn check(producer: ProducerName, declared: &Declared) -> ProducerReport {
    check_with_node_probe(producer, declared, &|_| None)
}

fn check_with_node_probe(
    producer: ProducerName,
    declared: &Declared,
    node_probe: &dyn Fn(&Path) -> Option<String>,
) -> ProducerReport {
    let target = Target::Real(producer);
    let trust = check_profile(target);
    let mut prerequisites = prerequisites(producer, declared);
    prerequisites.extend(native_resident_driver(producer));
    let pin = target.pin();
    let pinned = pin
        .as_ref()
        .map(|pin| pin.version.clone())
        .unwrap_or_default();
    let mut build_warning = None;
    let (state, found, reason) = match &pin {
        None => (
            State::Unverifiable,
            None,
            Some("producer is not pinned".to_owned()),
        ),
        // The same resolution `producer plan` verifies with (no `--executable`).
        Some(pin) => match detect::resolve(target, trust, pin, declared, None, None) {
            Ok(resolution) => {
                build_warning = resolution
                    .node
                    .as_ref()
                    .and_then(|node| node_probe(&node.path))
                    .map(|message| Diagnostic {
                        code: "producer_failed",
                        message,
                    });
                prerequisites.extend(resident_driver_modules(producer, &resolution));
                match prerequisites.iter().find(|need| {
                    !need.present
                        && (need.needed_for.contains(&"restrictedRun")
                            || need.needed_for.contains(&"residentRun"))
                }) {
                    Some(need) => (State::PrerequisiteMissing, None, Some(need.detail.clone())),
                    None => (State::Ready, None, None),
                }
            }
            Err(detect::Unavailable(reason, kind)) => {
                let state = match kind {
                    UnavailableKind::Missing => State::Missing,
                    UnavailableKind::WrongVersion { .. } => State::WrongVersion,
                    UnavailableKind::Unverifiable => State::Unverifiable,
                    // Resolution looks for rustup before the binary: with neither, the
                    // producer itself is missing.
                    UnavailableKind::PrerequisiteMissing
                        if producer == ProducerName::RustAnalyzer
                            && !rust_toolchain_dir(declared)
                                .is_some_and(|dir| dir.join("bin/rust-analyzer").is_file()) =>
                    {
                        State::Missing
                    }
                    UnavailableKind::PrerequisiteMissing => State::PrerequisiteMissing,
                };
                let found = match kind {
                    UnavailableKind::WrongVersion { found } => Some(found),
                    _ => None,
                };
                (state, found, Some(reason))
            }
        },
    };
    let install_command = (state != State::Ready)
        .then(|| pinned_install(producer, &declared.home))
        .flatten();
    // The launcher an install wrote, but resolution cannot see (#880).
    let hint = install_command
        .as_ref()
        .and_then(InstallCommand::output)
        .filter(|_| state == State::Missing)
        .filter(|output| output.is_file())
        .and_then(|output| {
            let dir = output.parent()?;
            (!declared.path_dirs.iter().any(|entry| entry == dir)).then(|| {
                format!(
                    "{} exists, but {} is not on the declared PATH; add it to PATH",
                    output.display(),
                    dir.display()
                )
            })
        });
    let install_command = install_command.map(|command| command.display());
    ProducerReport {
        name: producer.as_str(),
        languages: target.languages(),
        relevant: true,
        trust_profile: trust,
        state,
        pinned,
        found,
        reason,
        install_command,
        hint,
        prerequisites,
        coverage_warning: None,
        build_warning,
    }
}

/// Fill each producer's `coverageWarning` from the run records of the checkout at
/// `workspace`, read from its producer state without the daemon or the index. State that
/// cannot be read adds nothing: doctor still reports. The records are read from storage, which
/// owns them and executes nothing, not through a producer sibling: doctor reaches only
/// detection and the profiles (`producer_spawn_inventory`).
pub fn add_checkout_coverage(report: &mut Report, workspace: &Path) {
    let runs = (|| -> anyhow::Result<Vec<crate::store::producer_state::RunRecord>> {
        use crate::store::topology::{TopologyRoots, WorkspaceIdentity};
        let roots = TopologyRoots::production()?;
        let identity = WorkspaceIdentity::discover_unattached(Some(workspace), workspace)?;
        Ok(
            match crate::store::producer_state::StateDir::existing(&roots, &identity)? {
                Some(state) => state.runs()?,
                None => Vec::new(),
            },
        )
    })()
    .unwrap_or_default();
    add_coverage(report, &runs);
}

/// Fill each producer's `coverageWarning` from the checkout's run records, newest first
/// (#1511): the warning of its newest imported run. Records that cannot be read add nothing.
pub fn add_coverage(report: &mut Report, runs: &[crate::store::producer_state::RunRecord]) {
    for entry in &mut report.producers {
        entry.coverage_warning = runs
            .iter()
            .find(|record| {
                record.producer == entry.name && record.outcome.as_deref() == Some("imported")
            })
            .and_then(|record| record.coverage.as_ref())
            .and_then(|coverage| coverage.warning.clone());
    }
}

/// Root files besides `pom.xml` by which scip-java 0.14.2 detects another build tool: Gradle,
/// or its own SCIP build tool.
const NOT_MAVEN: [&str; 5] = [
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "gradlew",
    "lsif-java.json",
];
/// Maven's per-project command-line options, where the workaround for #987 goes.
const MAVEN_CONFIG: &str = ".mvn/maven.config";
/// The largest `.mvn/maven.config` doctor reads.
const MAX_MAVEN_CONFIG_BYTES: u64 = 64 * 1024;

/// The major version in `bash --version`'s first line, such as 3 for
/// `GNU bash, version 3.2.57(1)-release (arm64-apple-darwin26)`.
pub fn bash_major(version: &str) -> Option<u32> {
    let rest = version.lines().next()?.split("version ").nth(1)?;
    rest.split('.').next()?.trim().parse().ok()
}

/// Whether `.mvn/maven.config` text `config` leaves the compiler's `maxmem` or `meminitial`
/// with a value maven-compiler-plugin accepts ([`compiler_memory_value`]), so Maven passes javac
/// a `-J` option and the wrapper's launcher arguments are never empty. Maven 3.9 reads the file
/// one argument per line: each line is trimmed, and blank lines and lines starting with `#` are
/// skipped. A property is
/// `-Dkey=value` or `-D key=value` on one line, or `-D` (or `--define`) on a line followed by
/// `key=value` on the next, or `--define=key=value`; the value is the rest of the argument, and
/// a key without `=` is `true`. The last definition of a key wins. The older
/// whitespace-separated form, several arguments on one line, is not read.
pub fn maven_config_sets_compiler_memory(config: &str) -> bool {
    let mut define = false;
    let mut maxmem: Option<&str> = None;
    let mut meminitial: Option<&str> = None;
    for arg in config
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let property = if std::mem::take(&mut define) {
            Some(arg)
        } else if arg == "-D" || arg == "--define" {
            define = true;
            None
        } else {
            arg.strip_prefix("--define=")
                .or_else(|| arg.strip_prefix("-D"))
        };
        let Some(property) = property else { continue };
        let (key, value) = property.split_once('=').unwrap_or((property, "true"));
        match key.trim() {
            "maven.compiler.maxmem" => maxmem = Some(value),
            "maven.compiler.meminitial" => meminitial = Some(value),
            _ => {}
        }
    }
    [maxmem, meminitial]
        .into_iter()
        .flatten()
        .any(compiler_memory_value)
}

/// Whether maven-compiler-plugin passes javac `value` as `maxmem` or `meminitial`. Maven 3.9.12's
/// default plugin, 3.13.0, ignores any other value, so javac then gets no `-J` option.
/// `AbstractCompilerMojo.getMemoryValue` (maven-compiler-plugin-3.13.0,
/// `AbstractCompilerMojo.java#L859-L879`) accepts a non-empty value that is all digits
/// (megabytes) or digits followed by `m` or `M`; `1g` and `true` are ignored. Two differences
/// keep the warning where javac would still fail: at least one digit is required, because the
/// plugin also passes a bare `m` or `M`, which javac rejects as `-J-Xmxm`; and its digits are
/// `Character.isDigit`, where here they are ASCII, so another script's digits warn.
fn compiler_memory_value(value: &str) -> bool {
    let digits = value.strip_suffix(['m', 'M']).unwrap_or(value);
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
}

/// [`maven_config_sets_compiler_memory`] for the checkout's `.mvn/maven.config`, a regular file
/// of at most [`MAX_MAVEN_CONFIG_BYTES`]; `false` when there is none, it cannot be read, or it is
/// larger, because a later definition past the bound could override the value.
fn maven_compiler_memory_set(workspace: &Path) -> bool {
    use std::io::Read;
    let path = workspace.join(MAVEN_CONFIG);
    // A regular file only: opening a FIFO would block.
    if !std::fs::metadata(&path).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|file| {
            file.take(MAX_MAVEN_CONFIG_BYTES + 1)
                .read_to_end(&mut bytes)
        })
        .is_ok()
        && bytes.len() as u64 <= MAX_MAVEN_CONFIG_BYTES
        && maven_config_sets_compiler_memory(&String::from_utf8_lossy(&bytes))
}

/// The warning for a checkout whose trusted scip-java build is Maven's and would run scip-java
/// 0.14.2's javac wrapper (`#!/usr/bin/env bash`) under a bash older than 4 (#1755). The bash is
/// the first on the child's `PATH` of that run (#1510, #1528): the JDK's `bin`, the declared
/// `PATH`'s `mvn` directory when the checkout has no executable `mvnw`, then the system
/// directories. `probe` gives its major version; without one there is no warning. The
/// warning is left out when `.mvn/maven.config` already sets the workaround.
fn maven_bash_warning(
    workspace: &Path,
    declared: &Declared,
    probe: &dyn Fn(&Path) -> Option<u32>,
) -> Option<Diagnostic> {
    let maven = workspace.join("pom.xml").is_file()
        && NOT_MAVEN
            .iter()
            .all(|file| std::fs::symlink_metadata(workspace.join(file)).is_err());
    if !maven || maven_compiler_memory_set(workspace) {
        return None;
    }
    let jdk = detect::select_jdk(declared, None).ok();
    let mvn = (!detect::is_executable_file(&workspace.join("mvnw")))
        .then(|| detect::find_on_path("mvn", &declared.path_dirs))
        .flatten();
    let dirs: Vec<&Path> = jdk
        .iter()
        .map(|jdk| jdk.java.dir.as_path())
        .chain(mvn.as_deref())
        .collect();
    let bash = detect::find_on_path("bash", &profiles::child_path_dirs(&dirs))?.join("bash");
    let major = probe(&bash)?;
    (major < 4).then(|| Diagnostic {
        code: SCIP_JAVA_BASH_UNSUPPORTED,
        message: format!(
            "a trusted scip-java run of this Maven checkout runs scip-java 0.14.2's javac wrapper \
             with {} (bash {major}), where it stops with `LAUNCHER_ARGS[@]: unbound variable` \
             when Maven passes javac no -J option (scip-code/scip-java#987); add \
             -Dmaven.compiler.maxmem=<megabytes>m, such as -Dmaven.compiler.maxmem=1024m, on a \
             line of its own in the checkout's {MAVEN_CONFIG}",
            bash.display()
        ),
    })
}

/// Set scip-java's `buildWarning` for the checkout at `workspace` (#1755). `probe` gives the
/// major version of a `bash` executable, or `None` when it cannot tell; doctor itself runs
/// nothing.
pub fn add_maven_bash_warning(
    report: &mut Report,
    workspace: &Path,
    declared: &Declared,
    probe: &dyn Fn(&Path) -> Option<u32>,
) {
    if let Some(entry) = report
        .producers
        .iter_mut()
        .find(|entry| entry.name == ProducerName::ScipJava.as_str())
    {
        entry.build_warning = maven_bash_warning(workspace, declared, probe);
    }
}

/// The doctor reply for `workspace` (when one was found) under `declared`.
/// `workspace` is the resolved checkout, `Ok(None)` when none was found, or the discovery
/// error; `declared` is the declared environment or why it is invalid. Neither error stops
/// the report: each becomes a typed field.
pub fn report(
    workspace: Result<Option<&Path>, String>,
    declared: Result<&Declared, String>,
    node_probe: &dyn Fn(&Path) -> Option<String>,
) -> Report {
    let (workspace, workspace_error) = match workspace {
        Ok(found) => (found, None),
        Err(message) => (
            None,
            Some(Diagnostic {
                code: WORKSPACE_UNAVAILABLE,
                message,
            }),
        ),
    };
    let (languages, languages_error) = match workspace {
        None if workspace_error.is_some() => (None, None),
        None => (None, Some("no checkout found".to_owned())),
        Some(root) => match crate::capture::languages_present(root) {
            Ok(found) => (Some(found.into_iter().collect::<Vec<_>>()), None),
            Err(error) => (None, Some(format!("{error:#}"))),
        },
    };
    let (declared, environment_error) = match declared {
        Ok(declared) => (Some(declared), None),
        Err(message) => (
            None,
            Some(Diagnostic {
                code: ENVIRONMENT_INVALID,
                message,
            }),
        ),
    };
    let producers = ProducerName::ALL
        .into_iter()
        .filter_map(|producer| {
            let mut entry = check_with_node_probe(producer, declared?, node_probe);
            entry.relevant = languages.as_ref().is_none_or(|present| {
                entry
                    .languages
                    .iter()
                    .any(|language| present.contains(language))
            });
            Some(entry)
        })
        .collect();
    Report {
        workspace: workspace.map(|root| root.display().to_string()),
        workspace_error,
        environment_error,
        languages,
        languages_error,
        native_evidence: NATIVE_ONLY,
        producers,
    }
}

/// One producer's entry as text lines.
pub fn render_producer(entry: &ProducerReport) -> String {
    let mut out = String::new();
    let state = match (&entry.state, &entry.found) {
        (State::WrongVersion, Some(found)) => {
            format!("wrongVersion (found {found}, pinned {})", entry.pinned)
        }
        (State::Ready, _) => format!("ready ({})", entry.pinned),
        (state, _) => state.as_str().to_owned(),
    };
    let _ = writeln!(
        out,
        "{} ({}, {}): {state}",
        entry.name,
        entry.languages.join(", "),
        match entry.trust_profile {
            TrustProfile::Restricted => "restricted",
            TrustProfile::Trusted => "trusted",
        }
    );
    if let Some(reason) = &entry.reason {
        let _ = writeln!(out, "  reason: {reason}");
    }
    if let Some(hint) = &entry.hint {
        let _ = writeln!(out, "  hint: {hint}");
    }
    if let Some(command) = &entry.install_command {
        let _ = writeln!(out, "  install: {command}");
        let _ = writeln!(out, "    or: trellis producer install {}", entry.name);
    }
    if let Some(warning) = &entry.coverage_warning {
        let _ = writeln!(out, "  warning: {warning}");
    }
    if let Some(warning) = &entry.build_warning {
        let _ = writeln!(out, "  warning: {}: {}", warning.code, warning.message);
    }
    for need in entry.prerequisites.iter().filter(|need| !need.present) {
        let _ = writeln!(
            out,
            "  missing prerequisite {} (for {}): {}",
            need.name,
            need.needed_for.join(", "),
            need.detail
        );
    }
    out
}

/// The doctor reply as text.
pub fn render(report: &Report) -> String {
    let mut out = String::new();
    match (&report.workspace, &report.workspace_error) {
        (Some(root), _) => {
            let _ = writeln!(out, "Checkout: {root}");
        }
        (None, Some(error)) => {
            let _ = writeln!(out, "Checkout: {}: {}", error.code, error.message);
        }
        (None, None) => {
            let _ = writeln!(out, "Checkout: none found");
        }
    }
    if let Some(error) = &report.environment_error {
        let _ = writeln!(
            out,
            "Environment: {}: {}; no producer was checked",
            error.code, error.message
        );
    }
    match (&report.languages, &report.languages_error) {
        (Some(languages), _) if languages.is_empty() => {
            let _ = writeln!(out, "Languages: none");
        }
        (Some(languages), _) => {
            let _ = writeln!(out, "Languages: {}", languages.join(", "));
        }
        (None, None) if report.workspace_error.is_some() => {
            let _ = writeln!(out, "Languages: unknown; every producer is listed");
        }
        (None, error) => {
            let _ = writeln!(
                out,
                "Languages: unknown ({}); every producer is listed",
                error.as_deref().unwrap_or("not read")
            );
        }
    }
    let _ = writeln!(out, "{}", report.native_evidence);
    let _ = writeln!(out);
    for entry in report.producers.iter().filter(|entry| entry.relevant) {
        out.push_str(&render_producer(entry));
    }
    let other: Vec<&str> = report
        .producers
        .iter()
        .filter(|entry| !entry.relevant)
        .map(|entry| entry.name)
        .collect();
    if !other.is_empty() {
        let _ = writeln!(out, "Not needed for this checkout: {}", other.join(", "));
    }
    let _ = writeln!(
        out,
        "Trellis installs nothing on its own; `trellis producer install <producer>` runs the \
         pinned command only when you ask."
    );
    out
}
