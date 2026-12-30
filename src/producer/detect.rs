//! Producer detection, version verification (D3) and the declared environment
//! (D12). Every check is a file read or a hash: nothing here executes a
//! producer, a runtime, rustup, node or java.

use super::profiles::{Stub, Target};
use super::{ProducerName, TrustProfile};
use crate::scip_admission::{PinnedProducer, host_target};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt,
    fs::{self, File},
    io::Read,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

const MAX_PATH_BYTES: usize = 8192;
const MAX_PATH_ENTRIES: usize = 128;
const MAX_VALUE_BYTES: usize = 4096;
const MAX_PACKAGE_JSON_BYTES: u64 = 1024 * 1024;
/// Ancestors of an npm launcher searched for its package manifest.
const PACKAGE_ANCESTORS: usize = 4;
/// Entries of an environment's `lib/` looked at for its `pythonX.Y/site-packages`.
const MAX_LIB_ENTRIES: usize = 64;
/// ELF, Mach-O 64-bit (both byte orders) and fat Mach-O.
const NATIVE_MAGICS: [[u8; 4]; 4] = [
    [0x7f, b'E', b'L', b'F'],
    [0xfe, 0xed, 0xfa, 0xcf],
    [0xcf, 0xfa, 0xed, 0xfe],
    [0xca, 0xfe, 0xba, 0xbe],
];

/// The environment the CLI declares for resolution (D12). The daemon never
/// reads its own `PATH` or `HOME` for a producer.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Environment {
    #[serde(rename = "PATH")]
    pub path: String,
    #[serde(rename = "HOME")]
    pub home: String,
    #[serde(
        rename = "RUSTUP_HOME",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub rustup_home: Option<String>,
    #[serde(
        rename = "CARGO_HOME",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub cargo_home: Option<String>,
    #[serde(
        rename = "COURSIER_CACHE",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub coursier_cache: Option<String>,
    #[serde(
        rename = "COURSIER_ARCHIVE_CACHE",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub coursier_archive_cache: Option<String>,
    /// The configured JDK scip-java runs on, when no project toolchain selects one (#1510).
    #[serde(rename = "JAVA_HOME", default, skip_serializing_if = "Option::is_none")]
    pub java_home: Option<String>,
}

fn declared_value(name: &str) -> Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => anyhow::bail!("invalid_request: environment {name} is not UTF-8"),
    }
}

impl Environment {
    /// The calling process's declaration, as the CLI sends it.
    pub fn from_process() -> Result<Self> {
        let environment = Self {
            path: declared_value("PATH")?.unwrap_or_default(),
            home: declared_value("HOME")?
                .ok_or_else(|| anyhow::anyhow!("invalid_request: environment HOME is not set"))?,
            rustup_home: declared_value("RUSTUP_HOME")?,
            cargo_home: declared_value("CARGO_HOME")?,
            coursier_cache: declared_value("COURSIER_CACHE")?,
            coursier_archive_cache: declared_value("COURSIER_ARCHIVE_CACHE")?,
            java_home: declared_value("JAVA_HOME")?,
        };
        environment.validate()?;
        Ok(environment)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.path.len() <= MAX_PATH_BYTES && self.path.split(':').count() <= MAX_PATH_ENTRIES,
            "invalid_request: environment PATH bounds"
        );
        let absolute = |name: &str, value: &str| -> Result<()> {
            ensure!(
                value.len() <= MAX_VALUE_BYTES && Path::new(value).is_absolute(),
                "invalid_request: environment {name}"
            );
            Ok(())
        };
        absolute("HOME", &self.home)?;
        for (name, value) in [
            ("RUSTUP_HOME", &self.rustup_home),
            ("CARGO_HOME", &self.cargo_home),
            ("COURSIER_CACHE", &self.coursier_cache),
            ("COURSIER_ARCHIVE_CACHE", &self.coursier_archive_cache),
            ("JAVA_HOME", &self.java_home),
        ] {
            if let Some(value) = value {
                absolute(name, value)?;
            }
        }
        Ok(())
    }
}

/// The validated declaration with the defaults of D12 applied.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Declared {
    /// Absolute `PATH` directories in order; empty and relative entries are
    /// never resolved against the daemon's working directory.
    pub path_dirs: Vec<PathBuf>,
    pub home: PathBuf,
    pub rustup_home: PathBuf,
    pub cargo_home: PathBuf,
    pub coursier_cache: PathBuf,
    pub coursier_archive_cache: PathBuf,
    /// The configured `JAVA_HOME`, if any (#1510).
    pub java_home: Option<PathBuf>,
    /// The Trellis-owned Gradle and Maven user homes of trusted scip-java runs live under it
    /// (#1510): beside where the Coursier caches lived, so wrapper distributions and
    /// dependencies are downloaded once, not by every run.
    pub build_tool_home: PathBuf,
}

impl Declared {
    pub fn new(environment: &Environment) -> Result<Self> {
        environment.validate()?;
        let home = PathBuf::from(&environment.home);
        let pick = |value: &Option<String>, default: PathBuf| {
            value.as_deref().map_or(default, PathBuf::from)
        };
        let caches = if cfg!(target_os = "macos") {
            home.join("Library/Caches")
        } else {
            home.join(".cache")
        };
        let coursier = if cfg!(target_os = "macos") {
            caches.join("Coursier")
        } else {
            caches.join("coursier")
        };
        Ok(Self {
            path_dirs: environment
                .path
                .split(':')
                .filter(|entry| Path::new(entry).is_absolute())
                .map(PathBuf::from)
                .collect(),
            rustup_home: pick(&environment.rustup_home, home.join(".rustup")),
            cargo_home: pick(&environment.cargo_home, home.join(".cargo")),
            coursier_cache: pick(&environment.coursier_cache, coursier.join("v1")),
            coursier_archive_cache: pick(&environment.coursier_archive_cache, coursier.join("arc")),
            java_home: environment.java_home.as_deref().map(PathBuf::from),
            build_tool_home: caches.join(if cfg!(target_os = "macos") {
                "Trellis/producers"
            } else {
                "trellis/producers"
            }),
            home,
        })
    }
}

/// Why a producer cannot be planned: the text after `producer_unavailable: `, and
/// what kind of shortfall it is, for `producer doctor` (#880).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unavailable(pub String, pub UnavailableKind);

/// The kind of an [`Unavailable`]. The reason text stays the typed message; the kind
/// only classifies it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UnavailableKind {
    /// The producer's launcher or binary is not where resolution looks.
    Missing,
    /// A runtime or tool the producer needs (node, java, rustup, python3) is not on
    /// the declared `PATH`.
    PrerequisiteMissing,
    /// The launcher's package names another version.
    WrongVersion { found: String },
    /// Something was found but cannot be verified against the pin: a shim, a hash
    /// mismatch, an unreadable or non-UTF-8 path.
    Unverifiable,
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unavailable {}

impl Unavailable {
    pub fn into_error(self) -> anyhow::Error {
        anyhow::anyhow!("{}: {}", super::PRODUCER_UNAVAILABLE, self.0)
    }
}

fn unavailable<T>(reason: impl Into<String>) -> Result<T, Unavailable> {
    Err(Unavailable(reason.into(), UnavailableKind::Unverifiable))
}

fn missing<T>(reason: impl Into<String>) -> Result<T, Unavailable> {
    Err(Unavailable(reason.into(), UnavailableKind::Missing))
}

fn prerequisite<T>(reason: impl Into<String>) -> Result<T, Unavailable> {
    Err(Unavailable(
        reason.into(),
        UnavailableKind::PrerequisiteMissing,
    ))
}

/// An executable found by resolution and its content hash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Exe {
    pub path: PathBuf,
    pub sha256: String,
    /// The declared `PATH` directory it was found in (not canonicalized), or
    /// its parent for an explicit `--executable`.
    pub dir: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verification {
    /// `executableSha256`, `packageManifestVersion` or `testStub`.
    pub method: &'static str,
    pub observed: String,
}

/// The site-packages directory of the declared `python3`'s environment, and the Python version
/// its `lib/pythonX.Y` directory names (#1506). Found by reading directories; the interpreter is
/// never run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SitePackages {
    pub path: PathBuf,
    pub python_version: String,
}

/// Everything planning learned about one producer without running it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Resolution {
    /// The producer's launcher: scip-java, the npm entry point `main.js`, the
    /// rustup proxy, the pyrefly executable or the test stub.
    pub launcher: PathBuf,
    pub verification: Verification,
    pub node: Option<Exe>,
    pub java: Option<Exe>,
    /// The JDK scip-java runs on, passed as `JAVA_HOME` (#1510).
    pub java_home: Option<PathBuf>,
    /// The `gradle` or `mvn` a trusted scip-java run takes from the declared `PATH` when the
    /// checkout has no wrapper (#1510).
    pub build_tool: Option<BuildTool>,
    pub rustup: Option<Exe>,
    pub python3: Option<Exe>,
    /// Trusted Pyrefly: the declared `python3`'s site-packages, when one is found.
    pub site_packages: Option<SitePackages>,
}

/// A build tool from the declared `PATH`, by the name scip-java runs it as.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildTool {
    pub name: &'static str,
    pub exe: Exe,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeClaim {
    /// Descriptor provenance claims it as observed.
    Runtime,
    NotClaimed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeExecutable {
    pub name: String,
    pub path: String,
    pub sha256: String,
    pub generation: RuntimeClaim,
}

impl Resolution {
    /// Runtime executables for inspection, sorted by name.
    pub fn runtime_executables(&self) -> Vec<RuntimeExecutable> {
        let mut out = Vec::new();
        let mut push = |name: &str, exe: &Option<Exe>, generation| {
            if let Some(exe) = exe {
                out.push(RuntimeExecutable {
                    name: name.to_owned(),
                    path: exe.path.to_string_lossy().into_owned(),
                    sha256: exe.sha256.clone(),
                    generation,
                });
            }
        };
        if let Some(tool) = &self.build_tool {
            push(tool.name, &Some(tool.exe.clone()), RuntimeClaim::NotClaimed);
        }
        push("java", &self.java, RuntimeClaim::NotClaimed);
        push("node", &self.node, RuntimeClaim::Runtime);
        push("python3", &self.python3, RuntimeClaim::NotClaimed);
        push("rustup", &self.rustup, RuntimeClaim::NotClaimed);
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

fn utf8(path: &Path) -> Result<(), Unavailable> {
    if path.to_str().is_none() {
        return unavailable("path is not UTF-8");
    }
    Ok(())
}

fn short(hash: &str) -> &str {
    &hash[..hash.len().min(12)]
}

pub(super) fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The first declared directory holding an executable `name`.
pub(super) fn find_on_path(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter()
        .find(|dir| is_executable_file(&dir.join(name)))
        .cloned()
}

fn canonical(path: &Path) -> Result<PathBuf, Unavailable> {
    let resolved = fs::canonicalize(path).map_err(|_| {
        Unavailable(
            format!("cannot resolve {}", path.display()),
            UnavailableKind::Unverifiable,
        )
    })?;
    utf8(&resolved)?;
    Ok(resolved)
}

fn sha256_file(path: &Path) -> Result<String, Unavailable> {
    let unreadable = |_| {
        Unavailable(
            format!("cannot read {}", path.display()),
            UnavailableKind::Unverifiable,
        )
    };
    let mut file = File::open(path).map_err(unreadable)?;
    if !file.metadata().map_err(unreadable)?.is_file() {
        return unavailable(format!("{} is not a regular file", path.display()));
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(unreadable)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// The lowercase-hex SHA-256 of the regular file at `path`, for an install to check what it
/// fetched (#1506).
pub(super) fn sha256_of(path: &Path) -> Result<String, Unavailable> {
    sha256_file(path)
}

fn exe(path: PathBuf, dir: PathBuf) -> Result<Exe, Unavailable> {
    utf8(&path)?;
    utf8(&dir)?;
    let sha256 = sha256_file(&path)?;
    Ok(Exe { path, sha256, dir })
}

/// The first `name` on the declared `PATH`, canonicalized and hashed.
fn runtime_on_path(name: &str, declared: &Declared) -> Result<Exe, Unavailable> {
    let Some(dir) = find_on_path(name, &declared.path_dirs) else {
        return prerequisite(format!("no {name} on the declared PATH"));
    };
    exe(canonical(&dir.join(name))?, dir)
}

struct Package {
    name: String,
    version: String,
}

/// `package.json` of `dir`: no-follow, at most 1 MiB, closed parse of `name`
/// and `version`. Anything else is not a package manifest.
fn read_package(dir: &Path) -> Option<Package> {
    let value = package_manifest(dir)?;
    Some(Package {
        name: value.get("name")?.as_str()?.to_owned(),
        version: value.get("version")?.as_str()?.to_owned(),
    })
}

fn package_manifest(dir: &Path) -> Option<serde_json::Value> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join("package.json"))
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_PACKAGE_JSON_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_PACKAGE_JSON_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// The installed scip-typescript package directory a verified launcher belongs to: the nearest
/// ancestor whose `package.json` names `@sourcegraph/scip-typescript` and that holds
/// `dist/src/main.js` (#1417). The published package also ships a `dist/package.json` of the
/// same name, which is not the package root. The resident driver loads the package's own
/// modules from it.
pub fn scip_typescript_package(launcher: &Path) -> Option<PathBuf> {
    let wanted = SCIP_TYPESCRIPT_PACKAGE;
    launcher
        .ancestors()
        .skip(1)
        .take(PACKAGE_ANCESTORS)
        .find(|dir| {
            dir.join("dist/src/main.js").is_file()
                && read_package(dir).is_some_and(|package| package.name == wanted)
        })
        .map(Path::to_path_buf)
}

/// Resolve the producer's own TypeScript manifest without executing either package. This is
/// Node's search: every folder above the launcher, up to the root. npm can put TypeScript in
/// the package's own `node_modules` or beside the package. A nearer unreadable package shadows
/// all outer copies, just as it does at execution.
pub(crate) fn scip_typescript_compiler(launcher: &Path) -> Option<String> {
    scip_typescript_package(launcher)?;
    for dir in launcher.parent()?.ancestors() {
        if dir.file_name().is_some_and(|name| name == "node_modules") {
            continue;
        }
        let candidate = dir.join("node_modules/typescript");
        match fs::symlink_metadata(&candidate) {
            Ok(_) => {
                let directory = fs::canonicalize(candidate).ok()?;
                if !directory.join("lib/typescript.js").is_file() {
                    return None;
                }
                let installed = package_manifest(&directory)?;
                if installed.get("exports").is_some()
                    || !matches!(
                        installed["main"].as_str(),
                        Some("./lib/typescript.js" | "lib/typescript.js")
                    )
                    || installed["name"] != "typescript"
                {
                    return None;
                }
                return installed["version"].as_str().map(str::to_owned);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    None
}

fn is_native_executable(path: &Path) -> bool {
    let mut magic = [0_u8; 4];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .is_ok()
        && NATIVE_MAGICS.contains(&magic)
}

/// The npm package of the one npm-distributed producer, scip-typescript.
const SCIP_TYPESCRIPT_PACKAGE: &str = "@sourcegraph/scip-typescript";

fn resolve_npm(
    producer: ProducerName,
    pin: &PinnedProducer,
    declared: &Declared,
    executable: Option<&Path>,
) -> Result<Resolution, Unavailable> {
    let (launcher, launcher_dir) = match executable {
        Some(path) => (canonical(path)?, None),
        None => {
            let name = producer.as_str();
            let Some(dir) = find_on_path(name, &declared.path_dirs) else {
                return missing(format!("no {name} on the declared PATH"));
            };
            (canonical(&dir.join(name))?, Some(dir))
        }
    };
    let wanted = SCIP_TYPESCRIPT_PACKAGE;
    let package = launcher
        .ancestors()
        .skip(1)
        .take(PACKAGE_ANCESTORS)
        .filter_map(read_package)
        .find(|package| package.name == wanted);
    let Some(package) = package else {
        return unavailable("launcher is not an npm package entry point (shim?)");
    };
    if package.version != pin.version {
        return Err(Unavailable(
            format!("version {} != pinned {}", package.version, pin.version),
            UnavailableKind::WrongVersion {
                found: package.version,
            },
        ));
    }
    // npm -g and mise installs keep `node` next to the launcher: prefer it.
    let node_dir = match launcher_dir {
        Some(dir) if dir.join("node").exists() => dir,
        _ => find_on_path("node", &declared.path_dirs).ok_or_else(|| {
            Unavailable(
                "no node on the declared PATH".into(),
                UnavailableKind::PrerequisiteMissing,
            )
        })?,
    };
    let node_path = canonical(&node_dir.join("node"))?;
    if !is_native_executable(&node_path) {
        return unavailable("node is not a native executable (shim?)");
    }
    Ok(Resolution {
        launcher,
        verification: Verification {
            method: "packageManifestVersion",
            observed: package.version,
        },
        node: Some(exe(node_path, node_dir)?),
        java: None,
        java_home: None,
        build_tool: None,
        rustup: None,
        python3: None,
        site_packages: None,
    })
}

fn resolve_java(
    pin: &PinnedProducer,
    declared: &Declared,
    executable: Option<&Path>,
) -> Result<Resolution, Unavailable> {
    let launcher = match executable {
        Some(path) => canonical(path)?,
        None => {
            let Some(dir) = find_on_path("scip-java", &declared.path_dirs) else {
                return missing("no scip-java on the declared PATH");
            };
            canonical(&dir.join("scip-java"))?
        }
    };
    let observed = sha256_file(&launcher)?;
    if observed != pin.executable_hash {
        return unavailable(format!(
            "executable sha256 {} != pinned {}",
            short(&observed),
            short(&pin.executable_hash)
        ));
    }
    let jdk = select_jdk(declared, None)?;
    Ok(Resolution {
        launcher,
        verification: Verification {
            method: "executableSha256",
            observed,
        },
        node: None,
        java: Some(jdk.java),
        java_home: Some(jdk.home),
        build_tool: None,
        rustup: None,
        python3: None,
        site_packages: None,
    })
}

/// A JDK scip-java can run on: its home, with a `release` file and an executable `bin/java`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Jdk {
    pub home: PathBuf,
    /// `<home>/bin/java`, hashed; its `dir` is `<home>/bin`.
    pub java: Exe,
    /// The feature release `release` names in `JAVA_VERSION`, such as 21 for `"21.0.5"` and 8
    /// for `"1.8.0_402"`.
    pub major: Option<u32>,
}

/// Longest `release` file read.
const MAX_RELEASE_BYTES: u64 = 64 * 1024;

/// The feature release of a JDK's `release` file text (`JAVA_VERSION="21.0.5"`).
pub fn release_major(release: &str) -> Option<u32> {
    let value = release
        .lines()
        .find_map(|line| line.trim().strip_prefix("JAVA_VERSION="))?
        .trim()
        .trim_matches('"');
    let mut parts = value.split(['.', '_', '-', '+']);
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        return parts.next()?.parse().ok();
    }
    Some(first)
}

/// `home` as a JDK, or `None` when it is not one.
fn jdk_at(home: &Path) -> Option<Jdk> {
    let release = home.join("release");
    let file = File::open(&release).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(MAX_RELEASE_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    let bin = home.join("bin");
    let java = bin.join("java");
    if !is_executable_file(&java) {
        return None;
    }
    let java = exe(java, bin).ok()?;
    Some(Jdk {
        home: home.to_path_buf(),
        java,
        major: release_major(&text),
    })
}

/// The JDK of each `java` on the declared `PATH`, in order: the canonical binary's
/// `<home>/bin/java`. A launcher stub such as macOS's `/usr/bin/java`, outside any JDK home, is
/// skipped.
fn path_jdks(declared: &Declared) -> Vec<Jdk> {
    let mut out: Vec<Jdk> = Vec::new();
    for dir in &declared.path_dirs {
        let java = dir.join("java");
        if !is_executable_file(&java) {
            continue;
        }
        let Ok(real) = fs::canonicalize(&java) else {
            continue;
        };
        let Some(home) = real.parent().and_then(Path::parent) else {
            continue;
        };
        if out.iter().any(|jdk| jdk.home == home) {
            continue;
        }
        out.extend(jdk_at(home));
    }
    out
}

/// The JDK scip-java runs on (#1510). With a `toolchain` (the feature release a trusted
/// project's Gradle toolchain declares), the first JDK of that release: the configured
/// `JAVA_HOME`, then each `java` on the declared `PATH`. Without one, the configured
/// `JAVA_HOME`, else the first JDK on the declared `PATH`. A configured `JAVA_HOME` that is not
/// a JDK, or no JDK at all, is a typed prerequisite failure. Nothing is executed.
pub fn select_jdk(declared: &Declared, toolchain: Option<u32>) -> Result<Jdk, Unavailable> {
    let configured = match &declared.java_home {
        Some(home) => match jdk_at(home) {
            Some(jdk) => Some(jdk),
            None => {
                return prerequisite(format!(
                    "JAVA_HOME {} is not a JDK (no release file or bin/java)",
                    home.display()
                ));
            }
        },
        None => None,
    };
    match toolchain {
        Some(major) => configured
            .into_iter()
            .chain(path_jdks(declared))
            .find(|jdk| jdk.major == Some(major))
            .ok_or_else(|| {
                Unavailable(
                    format!(
                        "no JDK {major}, the Gradle toolchain the project declares, at JAVA_HOME \
                         or on the declared PATH"
                    ),
                    UnavailableKind::PrerequisiteMissing,
                )
            }),
        None => configured
            .or_else(|| path_jdks(declared).into_iter().next())
            .ok_or_else(|| {
                Unavailable(
                    "no JDK: set JAVA_HOME or put a JDK's java on the declared PATH".into(),
                    UnavailableKind::PrerequisiteMissing,
                )
            }),
    }
}

/// The `gradle` or `mvn` on the declared `PATH` that a trusted scip-java run without a wrapper
/// in the checkout runs (#1510).
pub fn resolve_build_tool(
    name: &'static str,
    declared: &Declared,
) -> Result<BuildTool, Unavailable> {
    let Some(dir) = find_on_path(name, &declared.path_dirs) else {
        return prerequisite(format!(
            "no {name} wrapper in the checkout and no {name} on the declared PATH"
        ));
    };
    let exe = exe(canonical(&dir.join(name))?, dir)?;
    Ok(BuildTool { name, exe })
}

/// The toolchain name rustup runs the pinned rust-analyzer on, `1.99.1` for
/// the pin version `1.99.1 (58cf8f9c 2026-10-13)`: the `rust-toolchain.toml`
/// channel (Decision 0017 Amendment 9).
pub fn rustup_toolchain(pin: &PinnedProducer) -> &str {
    pin.version.split(' ').next().unwrap_or(&pin.version)
}

fn resolve_rust(
    pin: &PinnedProducer,
    declared: &Declared,
    executable: Option<&Path>,
) -> Result<Resolution, Unavailable> {
    resolve_rust_on(&host_target(), pin, declared, executable)
}

/// Verify the rust-analyzer of toolchain `<pin>-<target>` against the hash pinned for `target`
/// (Decision 0017 Amendment 6).
pub(super) fn resolve_rust_on(
    target: &str,
    pin: &PinnedProducer,
    declared: &Declared,
    executable: Option<&Path>,
) -> Result<Resolution, Unavailable> {
    let Some(pinned_hash) = pin.target_hash(target) else {
        return unavailable(format!("no rust-analyzer pin for target {target}"));
    };
    let rustup = match executable {
        Some(path) => {
            let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
            exe(path.to_path_buf(), dir)?
        }
        None => {
            let Some(dir) = find_on_path("rustup", &declared.path_dirs) else {
                return prerequisite("no rustup on the declared PATH");
            };
            exe(dir.join("rustup"), dir)?
        }
    };
    let real = declared
        .rustup_home
        .join("toolchains")
        .join(format!("{}-{target}", rustup_toolchain(pin)))
        .join("bin/rust-analyzer");
    if !is_executable_file(&real) {
        return missing(format!("no rust-analyzer for host at {}", real.display()));
    }
    let observed = sha256_file(&canonical(&real)?)?;
    if observed != pinned_hash {
        return unavailable(format!(
            "executable sha256 {} != pinned {}",
            short(&observed),
            short(pinned_hash)
        ));
    }
    Ok(Resolution {
        launcher: rustup.path.clone(),
        verification: Verification {
            method: "executableSha256",
            observed,
        },
        node: None,
        java: None,
        java_home: None,
        build_tool: None,
        rustup: Some(rustup),
        python3: None,
        site_packages: None,
    })
}

/// Verify the `pyrefly` executable on the declared `PATH` (or `--executable`) against the hash
/// pinned for the host target (#1506). Pyrefly is one native executable: it needs no runtime.
fn resolve_pyrefly(
    pin: &PinnedProducer,
    declared: &Declared,
    executable: Option<&Path>,
) -> Result<Resolution, Unavailable> {
    let target = host_target();
    let Some(pinned_hash) = pin.target_hash(&target) else {
        return unavailable(format!("no pyrefly pin for target {target}"));
    };
    let launcher = match executable {
        Some(path) => canonical(path)?,
        None => {
            let Some(dir) = find_on_path("pyrefly", &declared.path_dirs) else {
                return missing("no pyrefly on the declared PATH");
            };
            canonical(&dir.join("pyrefly"))?
        }
    };
    let observed = sha256_file(&launcher)?;
    if observed != pinned_hash {
        return unavailable(format!(
            "executable sha256 {} != pinned {}",
            short(&observed),
            short(pinned_hash)
        ));
    }
    Ok(Resolution {
        launcher,
        verification: Verification {
            method: "executableSha256",
            observed,
        },
        node: None,
        java: None,
        java_home: None,
        build_tool: None,
        rustup: None,
        python3: None,
        site_packages: None,
    })
}

/// `X.Y` of a `pythonX.Y` directory or executable name, for Python 3.
fn python_version(name: &str) -> Option<&str> {
    let version = name.strip_prefix("python")?;
    let minor = version.strip_prefix("3.")?;
    (!minor.is_empty() && minor.len() <= 3 && minor.bytes().all(|b| b.is_ascii_digit()))
        .then_some(version)
}

/// The site-packages of the environment `python3` belongs to, read from the filesystem
/// (#1506). A virtual environment is found through the declared `PATH` directory, whose parent
/// holds `pyvenv.cfg`, because its `python3` links to the base interpreter outside it. Any
/// other interpreter's prefix is the parent of its canonical executable's directory. The
/// environment's `lib/pythonX.Y/site-packages` is used when it is the only one, or when the
/// executable's own name gives `X.Y`. Pyrefly is given this one directory: the `.pth` files in
/// it are not followed, so an editable install of the checkout does not put the checkout on
/// the package search path.
pub fn site_packages(python3: &Exe) -> Option<SitePackages> {
    let venv = python3
        .dir
        .parent()
        .filter(|env| env.join("pyvenv.cfg").is_file());
    let prefix = match venv {
        Some(env) => env.to_path_buf(),
        None => python3.path.parent()?.parent()?.to_path_buf(),
    };
    let own = python3
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(python_version);
    let mut found: Vec<SitePackages> = fs::read_dir(prefix.join("lib"))
        .ok()?
        .take(MAX_LIB_ENTRIES)
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let version = python_version(&name)?;
            let path = entry.path().join("site-packages");
            (path.is_dir() && path.to_str().is_some()).then(|| SitePackages {
                path,
                python_version: version.to_owned(),
            })
        })
        .collect();
    found.sort_by(|a, b| a.path.cmp(&b.path));
    match own {
        Some(version) if venv.is_none() => found
            .into_iter()
            .find(|site| site.python_version == version),
        _ => (found.len() == 1).then(|| found.remove(0)),
    }
}

fn resolve_stub(pin: &PinnedProducer, stub: Option<&Stub>) -> Result<Resolution, Unavailable> {
    let Some(stub) = stub else {
        return unavailable("test producer is not registered");
    };
    Ok(Resolution {
        launcher: canonical(&stub.path)?,
        verification: Verification {
            method: "testStub",
            observed: pin.version.clone(),
        },
        node: None,
        java: None,
        java_home: None,
        build_tool: None,
        rustup: None,
        python3: None,
        site_packages: None,
    })
}

/// Resolve and verify `target` independent of the trust profile.
pub fn resolve_base(
    target: Target,
    pin: &PinnedProducer,
    declared: &Declared,
    executable: Option<&Path>,
    stub: Option<&Stub>,
) -> Result<Resolution, Unavailable> {
    match target {
        Target::Stub => resolve_stub(pin, stub),
        Target::Real(ProducerName::ScipJava) => resolve_java(pin, declared, executable),
        Target::Real(ProducerName::RustAnalyzer) => resolve_rust(pin, declared, executable),
        Target::Real(ProducerName::Pyrefly) => resolve_pyrefly(pin, declared, executable),
        Target::Real(producer) => resolve_npm(producer, pin, declared, executable),
    }
}

/// Resolve everything the row for `trust` needs: trusted Pyrefly also needs the declared
/// `python3`, whose environment's site-packages it is given (#1506).
pub fn resolve(
    target: Target,
    trust: TrustProfile,
    pin: &PinnedProducer,
    declared: &Declared,
    executable: Option<&Path>,
    stub: Option<&Stub>,
) -> Result<Resolution, Unavailable> {
    let mut resolution = resolve_base(target, pin, declared, executable, stub)?;
    if target == Target::Real(ProducerName::Pyrefly) && trust == TrustProfile::Trusted {
        let python3 = runtime_on_path("python3", declared)?;
        resolution.site_packages = site_packages(&python3);
        resolution.python3 = Some(python3);
    }
    Ok(resolution)
}

// --- Released native resident drivers (#1419, #1508) ---

/// A resident driver Trellis releases as a native binary per target, beside `trellis`, and
/// pins in the producer's delta mode: rust-analyzer's (#1419) and Pyrefly's (#1508).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeDriver {
    RustAnalyzer,
    Pyrefly,
}

impl NativeDriver {
    /// The native driver of `producer`, if it has one.
    pub fn of(producer: ProducerName) -> Option<Self> {
        match producer {
            ProducerName::RustAnalyzer => Some(Self::RustAnalyzer),
            ProducerName::Pyrefly => Some(Self::Pyrefly),
            ProducerName::ScipJava | ProducerName::ScipTypescript => None,
        }
    }

    /// The binary's file name, beside `trellis` and in a server's `driver/`; also its
    /// `generation.runtime` entry's name.
    pub fn file(self) -> &'static str {
        match self {
            Self::RustAnalyzer => RUST_DRIVER_FILE,
            Self::Pyrefly => PYREFLY_DRIVER_FILE,
        }
    }

    /// It writes an expansion sidecar beside each artifact (#1690), which its producer's batch
    /// command never does.
    pub fn writes_expansions(self) -> bool {
        self == Self::RustAnalyzer
    }

    /// The key its ready line and replies name the engine version under.
    pub fn engine_key(self) -> &'static str {
        match self {
            Self::RustAnalyzer => "rustAnalyzer",
            Self::Pyrefly => "pyrefly",
        }
    }

    /// The producer and the command `producer doctor` names for its batch runs.
    pub fn producer(self) -> (&'static str, &'static str) {
        match self {
            Self::RustAnalyzer => ("rust-analyzer", "rust-analyzer scip"),
            Self::Pyrefly => ("pyrefly", "pyrefly check --report-scip"),
        }
    }

    /// The test-support variable that names a driver binary in its place, qualified.
    #[cfg(feature = "test-support")]
    fn test_variable(self) -> &'static str {
        match self {
            Self::RustAnalyzer => "TRELLIS_TEST_RA_DRIVER",
            Self::Pyrefly => "TRELLIS_TEST_PYREFLY_DRIVER",
        }
    }

    fn test_driver(self) -> Option<PathBuf> {
        #[cfg(feature = "test-support")]
        if let Some(path) = std::env::var_os(self.test_variable()) {
            return Some(PathBuf::from(path));
        }
        None
    }
}

/// rust-analyzer's resident driver binary, beside `trellis`.
pub const RUST_DRIVER_FILE: &str = "trellis-rust-analyzer-driver";
/// Pyrefly's resident driver binary, beside `trellis`.
pub const PYREFLY_DRIVER_FILE: &str = "trellis-pyrefly-driver";
/// The run record's notes when a producer with a native driver keeps its batch command
/// (#1419 design §7).
pub const NO_DRIVER: &str = "resident: no driver";
pub const NOT_QUALIFIED: &str = "resident: not qualified";

/// The installed driver: its file beside the running `trellis`, or, in a test-support build,
/// the one its test variable names.
fn installed_native_driver(driver: NativeDriver) -> Option<PathBuf> {
    if let Some(path) = driver.test_driver() {
        return Some(path);
    }
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join(driver.file()))
}

/// `path` opened, if it is a regular file.
fn open_file(path: &Path) -> Option<File> {
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    File::open(path).ok()
}

/// The SHA-256 of a regular file, read without following its contents anywhere else.
fn file_sha256(path: &Path) -> Option<String> {
    open_sha256(&mut open_file(path)?)
}

pub(super) fn open_sha256(file: &mut File) -> Option<String> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Some(hex::encode(hash.finalize()))
}

/// What identifies an unchanged file: its device, inode, size, and modification and change times.
type FileStamp = (u64, u64, u64, (i64, i64), (i64, i64));

/// [`native_resident_driver`]'s answer for a caller that asks often and runs nothing (#1834):
/// the binary is hashed again only once its file changed.
#[derive(Default)]
pub struct DriverCheck(Mutex<Option<(PathBuf, FileStamp, String)>>);

impl DriverCheck {
    pub fn qualified(&self, driver: NativeDriver, pin: &PinnedProducer) -> bool {
        qualified_native_driver(driver, pin, |path| self.sha256(path, open_sha256)).is_ok()
    }

    /// `path`'s SHA-256, from `hash` unless its file is the one hashed last. The stamp is the
    /// opened file's, read before its bytes: it names what was hashed, and a file changed or
    /// replaced meanwhile is hashed again at the next call.
    pub(super) fn sha256(
        &self,
        path: &Path,
        hash: impl FnOnce(&mut File) -> Option<String>,
    ) -> Option<String> {
        use std::os::unix::fs::MetadataExt;
        let mut opened = open_file(path)?;
        let file = opened.metadata().ok()?;
        let stamp = (
            file.dev(),
            file.ino(),
            file.len(),
            (file.mtime(), file.mtime_nsec()),
            (file.ctime(), file.ctime_nsec()),
        );
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, seen, sha256)) = &*known
            && at == path
            && *seen == stamp
        {
            return Some(sha256.clone());
        }
        let sha256 = hash(&mut opened)?;
        *known = Some((path.to_owned(), stamp, sha256.clone()));
        Some(sha256)
    }
}

/// The installed native resident driver and its SHA-256, when the pin's delta mode qualifies it
/// for this target (#1419 A4, #1508 A4), or the note of why it is not used. In a test-support
/// daemon, a driver its test variable names stands in qualified. Nothing is executed.
pub fn native_resident_driver(
    driver: NativeDriver,
    pin: &PinnedProducer,
) -> std::result::Result<(PathBuf, String), &'static str> {
    qualified_native_driver(driver, pin, file_sha256)
}

fn qualified_native_driver(
    driver: NativeDriver,
    pin: &PinnedProducer,
    sha256_of: impl FnOnce(&Path) -> Option<String>,
) -> std::result::Result<(PathBuf, String), &'static str> {
    let path = installed_native_driver(driver).ok_or(NO_DRIVER)?;
    let sha256 = sha256_of(&path).ok_or(NO_DRIVER)?;
    let test_driver = driver.test_driver().is_some();
    if !test_driver && !crate::producer_pin::native_driver_qualified(pin, &sha256) {
        return Err(NOT_QUALIFIED);
    }
    Ok((path, sha256))
}
