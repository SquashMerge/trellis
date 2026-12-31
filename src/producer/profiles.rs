//! The closed producer x trust-profile table (§3.3): the only source of a
//! producer command, its child environment and `PATH`, its worktree omissions
//! and additions, its policy reports and its generation provenance (D4). The table's
//! static vocabulary (`Target`, `Row`, `row`, `rules` and the rule types) is in
//! `crate::producer_profiles`, re-exported here.

use super::detect::{Declared, Resolution, RuntimeExecutable, rustup_toolchain};
use super::{ProducerName, TrustProfile};
pub use crate::producer_profiles::{
    Generated, Omission, PYREFLY_PROJECT_CONFIG, Row, Rules, SCIP_TYPESCRIPT_TSCONFIG, STUB_NAME,
    Target, refusal, row, rows, rules,
};
use crate::scip_admission::PinnedProducer;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const SYSTEM_PATH: [&str; 2] = ["/usr/bin", "/bin"];

/// A test-support build reads the stub's language from the environment, so this stays here.
impl Target {
    /// The languages its artifact covers.
    pub fn languages(self) -> &'static [&'static str] {
        match self {
            Self::Real(producer) => {
                crate::scip_admission::producer_languages(producer.as_str()).unwrap_or(&[])
            }
            Self::Stub => crate::scip_admission::stub_languages(),
        }
    }
}

/// Names `--producer` accepts on the command line.
pub fn cli_producer_names() -> Vec<&'static str> {
    let mut names: Vec<_> = ProducerName::ALL.map(ProducerName::as_str).to_vec();
    if cfg!(feature = "test-support") {
        names.push(STUB_NAME);
    }
    names
}

/// The test producer, registered through the daemon's environment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stub {
    pub path: PathBuf,
    pub args: Vec<String>,
}

impl Stub {
    /// `TRELLIS_TEST_PRODUCER_STUB` and `TRELLIS_TEST_PRODUCER_STUB_ARGS`
    /// (a JSON array); only a test-support build reads them.
    pub fn from_env() -> Option<Self> {
        #[cfg(feature = "test-support")]
        {
            let path = PathBuf::from(std::env::var_os("TRELLIS_TEST_PRODUCER_STUB")?);
            if !path.is_absolute() {
                return None;
            }
            let args = match std::env::var("TRELLIS_TEST_PRODUCER_STUB_ARGS") {
                Ok(raw) => serde_json::from_str(&raw).ok()?,
                Err(_) => Vec::new(),
            };
            Some(Self { path, args })
        }
        #[cfg(not(feature = "test-support"))]
        None
    }
}

/// A symlink in the run's private `bin/`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BinLink {
    pub name: String,
    pub target: PathBuf,
}

/// What the owner would run, with every path under `run`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandSpec {
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub bin_links: Vec<BinLink>,
}

/// The resident scip-typescript driver's argument for a run with Trellis's generated config,
/// which the batch driver reads in its table (#2058).
pub(crate) const GENERATED_PROJECT_FLAG: &str = "--generated-project";

/// Wrap a candidate-bearing batch command, an active link table or a generated project. Both
/// trust rows keep their stock heap, environment and index arguments. Without any of these, the
/// command remains stock.
pub(crate) fn package_command(
    mut command: CommandSpec,
    run: &str,
    packages: Option<&super::worktree::PackageInputs>,
) -> CommandSpec {
    if packages.is_some_and(super::worktree::PackageInputs::uses_wrapper) {
        let input = format!("{run}/{}", super::worktree::PACKAGE_INPUT_DIR);
        command.argv.insert(2, format!("{input}/driver.cjs"));
        command.argv.insert(4, format!("{input}/table.json"));
        command
            .argv
            .insert(5, format!("{run}/out/{}", super::worktree::PACKAGE_REPORT));
    }
    command
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A child's `PATH` directories: `dirs`, then the system directories.
pub fn child_path_dirs(dirs: &[&Path]) -> Vec<PathBuf> {
    dirs.iter()
        .map(|dir| dir.to_path_buf())
        .chain(SYSTEM_PATH.map(PathBuf::from))
        .collect()
}

fn path_with(dirs: &[&Path]) -> String {
    child_path_dirs(dirs)
        .iter()
        .map(|dir| text(dir))
        .collect::<Vec<_>>()
        .join(":")
}

fn lang() -> &'static str {
    if cfg!(target_os = "macos") {
        "en_US.UTF-8"
    } else {
        "C.UTF-8"
    }
}

/// Node's default V8 old-space limit on a 64-bit host, in MiB.
pub const NODE_DEFAULT_HEAP_MIB: u64 = 4096;

/// The V8 old-space limit a Node-launched producer gets for a `memory_mib` bound (#957): 80% of
/// it, leaving the rest for code, stacks, buffers and the young generation, and never below
/// Node's default, which a run already had.
pub fn node_heap_mib(memory_mib: u64) -> u64 {
    (memory_mib * 4 / 5).max(NODE_DEFAULT_HEAP_MIB)
}

/// The command of `row`. `resolution` must come from the same row (the
/// launcher, `node`, `java`, `rustup` and `python3` each row consumes), and `rules` from the
/// same plan. `memory_mib` is the run's memory bound, which sizes a Node producer's heap.
#[allow(clippy::too_many_arguments)]
pub fn command(
    row: &Row,
    resolution: &Resolution,
    declared: &Declared,
    stub: Option<&Stub>,
    pin: &PinnedProducer,
    rules: &Rules,
    run: &str,
    memory_mib: u64,
) -> CommandSpec {
    let out = format!("{run}/out/index.scip");
    let mut env = BTreeMap::from([
        ("HOME".to_owned(), format!("{run}/home")),
        ("TMPDIR".to_owned(), format!("{run}/tmp")),
        ("LANG".to_owned(), lang().to_owned()),
    ]);
    let launcher = text(&resolution.launcher);
    let bin_links = Vec::new();
    let node_dir = resolution.node.as_ref().map(|node| node.dir.as_path());
    let heap = format!("--max-old-space-size={}", node_heap_mib(memory_mib));
    let argv: Vec<String>;
    let path: String;
    match (row.target, row.trust) {
        (Target::Stub, _) => {
            let mut v = vec![launcher];
            v.extend(stub.map(|stub| stub.args.clone()).unwrap_or_default());
            v.extend(["index".into(), "--output".into(), out]);
            argv = v;
            path = SYSTEM_PATH.join(":");
            if keeps_build_data(row) {
                env.insert("CARGO_TARGET_DIR".into(), format!("{run}/target"));
            }
        }
        (Target::Real(ProducerName::ScipTypescript), _) => {
            let node = resolution.node.as_ref().map(|n| text(&n.path));
            argv = vec![
                node.unwrap_or_default(),
                heap,
                launcher,
                "index".into(),
                "--output".into(),
                out,
                "--no-progress-bar".into(),
            ];
            path = path_with(&node_dir.into_iter().collect::<Vec<_>>());
        }
        (Target::Real(ProducerName::Pyrefly), trust) => {
            let mut v = vec![
                launcher,
                "check".into(),
                // The worktree's own: the checkout's in the trusted profile, else the one the
                // row generates, so Pyrefly never searches the run directory's ancestors.
                "--config".into(),
                "pyproject.toml".into(),
                "--report-scip".into(),
                out,
                "--report-scip-project-name".into(),
                rules
                    .arg(super::settings::PYTHON_PROJECT_NAME_FLAG)
                    .unwrap_or(super::settings::PYTHON_PROJECT_NAME)
                    .to_owned(),
                "--report-scip-project-version".into(),
                rules
                    .arg(super::settings::PYTHON_PROJECT_VERSION_FLAG)
                    .unwrap_or(super::settings::PYTHON_PROJECT_VERSION)
                    .to_owned(),
                // Pyrefly never runs an interpreter; the trusted profile names the
                // environment's site-packages instead (#1506).
                "--skip-interpreter-query".into(),
                "--output-format".into(),
                "omit-errors".into(),
                "--summary=none".into(),
            ];
            // The module roots the plan derived, longest first, and only those (#1506).
            // With none derived, the checkout root alone.
            v.push("--disable-search-path-heuristics=true".into());
            let search = super::settings::PYREFLY_SEARCH_PATH;
            let roots: Vec<&str> = rules
                .args
                .iter()
                .filter(|(flag, _)| *flag == search)
                .map(|(_, root)| root.as_str())
                .collect();
            for root in if roots.is_empty() { vec!["."] } else { roots } {
                v.extend([search.to_owned(), root.to_owned()]);
            }
            // The names of the sources no import can name (#1506), when there are any.
            let names = super::settings::PYREFLY_MODULE_NAMES;
            if rules.generated.iter().any(|file| file.path == names) {
                v.extend(["--module-names".into(), format!("{run}/{names}")]);
            }
            if trust == TrustProfile::Trusted
                && let Some(site) = &resolution.site_packages
            {
                v.extend([
                    "--site-package-path".into(),
                    text(&site.path),
                    "--python-version".into(),
                    site.python_version.clone(),
                ]);
            }
            argv = v;
            // Pyrefly runs nothing: the restricted child's PATH names only the run's `bin`,
            // which holds nothing.
            path = match trust {
                TrustProfile::Restricted => format!("{run}/bin"),
                TrustProfile::Trusted => SYSTEM_PATH.join(":"),
            };
        }
        (Target::Real(ProducerName::ScipJava), trust) => {
            let mut v = vec![launcher, "index".into(), "--output".into(), out];
            // The build tool the project's files select (#717), in the trusted profile.
            if let Some(tool) = rules.arg("--build-tool") {
                v.extend(["--build-tool".into(), tool.to_owned()]);
            }
            // A run in the checkout (#1528) keeps scip-java's own intermediate files in the
            // run's private `tmp/`, not under the checkout's build output directory.
            if runs_in_checkout(row) {
                v.extend(["--targetroot".into(), format!("{run}/tmp/scip-targetroot")]);
            }
            argv = v;
            // The resolved JDK (#1510): scip-java 0.14 provisions none, and reads JAVA_HOME.
            // A trusted run without a wrapper in the checkout also finds `gradle` or `mvn`.
            let dirs: Vec<&Path> = resolution
                .java
                .iter()
                .chain(resolution.build_tool.iter().map(|tool| &tool.exe))
                .map(|exe| exe.dir.as_path())
                .collect();
            path = path_with(&dirs);
            if let Some(home) = &resolution.java_home {
                env.insert("JAVA_HOME".into(), text(home));
            }
            if trust == TrustProfile::Trusted {
                env.insert("GRADLE_OPTS".into(), "-Dorg.gradle.daemon=false".into());
                // Trellis-owned build tool homes (#1510), kept across runs.
                for (name, dir) in declared_caches(row, declared) {
                    env.insert(name.into(), text(&dir));
                }
                // Maven 3.9 reads its settings from Java's `user.home`, which the JVM takes from
                // the account, not `HOME`, so a Maven build gets the Trellis-owned home there.
                // `mvn` expands `MAVEN_OPTS` unquoted, so the properties go through
                // `JDK_JAVA_OPTIONS`, which the `java` launcher parses with quotes.
                // A home no quoting can pass was refused when the plan was prepared.
                if rules.arg("--build-tool") == Some("Maven")
                    && let Ok(options) = maven_java_options(declared)
                {
                    env.insert("JDK_JAVA_OPTIONS".into(), options);
                }
            }
        }
        (Target::Real(ProducerName::RustAnalyzer), _) => {
            let mut v = vec![
                launcher,
                "run".into(),
                rustup_toolchain(pin).to_owned(),
                "rust-analyzer".into(),
                "scip".into(),
                ".".into(),
                "--output".into(),
                out,
            ];
            // The project's settings (#717), when any is not rust-analyzer's default.
            let config = super::settings::RUST_ANALYZER_CONFIG;
            if rules.generated.iter().any(|file| file.path == config) {
                v.extend(["--config-path".into(), format!("{run}/{config}")]);
            }
            argv = v;
            let rustup_dir = resolution
                .rustup
                .as_ref()
                .map(|rustup| rustup.dir.as_path());
            path = path_with(&rustup_dir.into_iter().collect::<Vec<_>>());
            env.insert("RUSTUP_HOME".into(), text(&declared.rustup_home));
            env.insert("CARGO_HOME".into(), text(&declared.cargo_home));
            env.insert("CARGO_TARGET_DIR".into(), format!("{run}/target"));
            env.insert("RUSTUP_AUTO_INSTALL".into(), "0".into());
        }
    }
    env.insert("PATH".into(), path);
    CommandSpec {
        argv,
        env,
        bin_links,
    }
}

/// Whether a run of `row` that exited with `code` wrote its index: on 0, and for Pyrefly also
/// on 1, its exit after writing the index when the check found type errors (#1506). Pyrefly
/// exits 1 on an error of its own too; the run tells them apart by the index.
pub fn exit_writes_index(row: &Row, code: i32) -> bool {
    code == 0 || (row.target == Target::Real(ProducerName::Pyrefly) && code == 1)
}

/// Whether runs of `row` keep their `CARGO_TARGET_DIR` build data for the next run of the
/// same checkout (#1414): rust-analyzer's build scripts and proc macros. A test-support daemon
/// with `TRELLIS_TEST_PRODUCER_BUILD_DATA=1` gives the test stub one as well.
pub fn keeps_build_data(row: &Row) -> bool {
    match row.target {
        Target::Real(producer) => producer == ProducerName::RustAnalyzer,
        Target::Stub => {
            cfg!(feature = "test-support")
                && std::env::var("TRELLIS_TEST_PRODUCER_BUILD_DATA").as_deref() == Ok("1")
        }
    }
}

/// Whether runs of `row` execute in the checkout itself rather than in a controlled worktree
/// (#1528, owner ruling A): trusted scip-java, whose Gradle or Maven build needs the real
/// checkout (its `.git`, resources and build logic). The run binds the captured revision before
/// the producer starts and checks it again after. A test-support daemon with
/// `TRELLIS_TEST_PRODUCER_IN_CHECKOUT=1` runs the test stub there as well.
pub fn runs_in_checkout(row: &Row) -> bool {
    match (row.target, row.trust) {
        (Target::Real(ProducerName::ScipJava), TrustProfile::Trusted) => true,
        (Target::Real(_), _) => false,
        (Target::Stub, _) => {
            cfg!(feature = "test-support")
                && std::env::var("TRELLIS_TEST_PRODUCER_IN_CHECKOUT").as_deref() == Ok("1")
        }
    }
}

/// `value` as one quoted `JDK_JAVA_OPTIONS` argument: in double quotes, or in single quotes when
/// it holds a double quote. The launcher strips the quotes and keeps spaces; it has no escape,
/// so a value holding both quote characters has no quoting.
pub fn java_option_quoted(value: &str) -> Option<String> {
    match (value.contains('"'), value.contains('\'')) {
        (true, true) => None,
        (true, false) => Some(format!("'{value}'")),
        (false, _) => Some(format!("\"{value}\"")),
    }
}

/// A Maven build's `JDK_JAVA_OPTIONS` (#1510): Java's `user.home` and `maven.repo.local` in the
/// Trellis-owned Maven home. A home path that holds both `'` and `"` cannot be quoted, and is
/// the typed refusal `invalid_request`.
pub fn maven_java_options(declared: &Declared) -> anyhow::Result<String> {
    let maven = maven_home(declared);
    let quoted = |path: &Path| {
        java_option_quoted(&text(path)).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid_request: the Trellis Maven home {} holds both ' and \", which \
                 JDK_JAVA_OPTIONS cannot quote; use a HOME without both",
                maven.display()
            )
        })
    };
    Ok(format!(
        "-Duser.home={} -Dmaven.repo.local={}",
        quoted(&maven)?,
        quoted(&maven.join("repository"))?
    ))
}

/// The Trellis-owned Gradle user home of trusted scip-java runs (#1510).
pub fn gradle_home(declared: &Declared) -> PathBuf {
    declared.build_tool_home.join("gradle")
}

/// The Trellis-owned Maven user home of trusted scip-java runs (#1510); its `repository` is
/// the local repository.
pub fn maven_home(declared: &Declared) -> PathBuf {
    declared.build_tool_home.join("maven")
}

/// Cache locations the row's environment declares to the producer. Trusted scip-java runs
/// share the Trellis-owned Gradle and Maven user homes, which a run creates when absent.
pub fn declared_caches(row: &Row, declared: &Declared) -> Vec<(&'static str, PathBuf)> {
    match (row.target, row.trust) {
        (Target::Real(ProducerName::ScipJava), TrustProfile::Trusted) => vec![
            ("GRADLE_USER_HOME", gradle_home(declared)),
            ("MAVEN_USER_HOME", maven_home(declared)),
        ],
        (Target::Real(ProducerName::RustAnalyzer), _) => vec![
            ("RUSTUP_HOME", declared.rustup_home.clone()),
            ("CARGO_HOME", declared.cargo_home.clone()),
        ],
        _ => Vec::new(),
    }
}

/// The declared caches a run of `row` creates before it starts, private to the user: the
/// Trellis-owned build tool homes of trusted scip-java (#1510).
pub fn created_caches(row: &Row, declared: &Declared) -> Vec<PathBuf> {
    match (row.target, row.trust) {
        (Target::Real(ProducerName::ScipJava), TrustProfile::Trusted) => {
            vec![gradle_home(declared), maven_home(declared)]
        }
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Allow,
    Deny,
    NotApplicable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Enforcement {
    /// Trellis does not provide what the action needs.
    Structural,
    ProducerFlag,
    Advisory,
    NotEnforced,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Policy {
    pub decision: Decision,
    pub enforcement: Enforcement,
    pub detail: String,
}

fn policy(decision: Decision, enforcement: Enforcement, detail: &str) -> Policy {
    Policy {
        decision,
        enforcement,
        detail: detail.to_owned(),
    }
}

fn not_applicable() -> Policy {
    policy(
        Decision::NotApplicable,
        Enforcement::NotEnforced,
        "the producer has no such step",
    )
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Policies {
    pub network: Policy,
    pub package_manager: Policy,
    pub java_build_logic: Policy,
    pub annotation_processors: Policy,
    pub javascript_lifecycle_scripts: Policy,
    pub rust_build_scripts: Policy,
    pub rust_proc_macros: Policy,
    pub python_environment_inspection: Policy,
}

/// Allow or deny per policy; the default is deny. No policy claims a
/// filesystem or network sandbox.
pub fn policies(row: &Row) -> Policies {
    use Decision::{Allow, Deny};
    use Enforcement::{NotEnforced, ProducerFlag, Structural};
    let restricted = row.trust == TrustProfile::Restricted;
    let mut all = Policies {
        network: policy(
            Deny,
            NotEnforced,
            "Trellis requests no download and does not isolate the network",
        ),
        package_manager: policy(
            Deny,
            Structural,
            "no package manager is invoked and no workspace-discovery flag is passed",
        ),
        java_build_logic: not_applicable(),
        annotation_processors: not_applicable(),
        javascript_lifecycle_scripts: not_applicable(),
        rust_build_scripts: not_applicable(),
        rust_proc_macros: not_applicable(),
        python_environment_inspection: not_applicable(),
    };
    match row.target {
        Target::Stub => {}
        Target::Real(ProducerName::ScipTypescript) => {
            all.javascript_lifecycle_scripts = policy(
                Deny,
                Structural,
                "no package manager runs, so no lifecycle script can",
            );
        }
        Target::Real(ProducerName::Pyrefly) => {
            all.python_environment_inspection = if restricted {
                policy(
                    Deny,
                    ProducerFlag,
                    "--skip-interpreter-query and no --site-package-path: Pyrefly runs no interpreter and reads no installed package; pyproject.toml is omitted and the child PATH is the run's empty bin directory; not an OS sandbox",
                )
            } else {
                policy(
                    Allow,
                    NotEnforced,
                    "the declared python3's site-packages is passed with --site-package-path and read; --skip-interpreter-query, so no interpreter runs; pyproject.toml is included",
                )
            };
        }
        Target::Real(ProducerName::ScipJava) => {
            if restricted {
                all.network = policy(
                    Deny,
                    NotEnforced,
                    "the Trellis-written lsif-java.json declares no dependencies and scip-java 0.14 provisions no JDK, so nothing asks for a download; the network is not isolated",
                );
                all.package_manager = policy(
                    Deny,
                    Structural,
                    "Gradle and Maven build files are omitted, so scip-java cannot select either",
                );
                all.java_build_logic = policy(
                    Deny,
                    Structural,
                    "build files are omitted and a Trellis-written lsif-java.json declares no dependencies",
                );
                all.annotation_processors = policy(
                    Deny,
                    Structural,
                    "no dependency jars are supplied, so none can be discovered",
                );
            } else {
                all.network = policy(
                    Allow,
                    NotEnforced,
                    "the project's Gradle or Maven, or its wrapper, may download distributions and dependencies into the Trellis-owned GRADLE_USER_HOME and MAVEN_USER_HOME",
                );
                all.package_manager = policy(
                    Allow,
                    NotEnforced,
                    "scip-java runs the project's Gradle or Maven build, through the checkout's wrapper when it has one; GRADLE_OPTS=-Dorg.gradle.daemon=false",
                );
                all.java_build_logic = policy(
                    Allow,
                    NotEnforced,
                    "the build runs in the checkout itself (#1528), so its build files and their logic run and its build output directories are written as by the user's own build",
                );
                all.annotation_processors = policy(
                    Allow,
                    NotEnforced,
                    "the build resolves and runs annotation processors",
                );
            }
        }
        Target::Real(ProducerName::RustAnalyzer) => {
            all.network = policy(
                Allow,
                NotEnforced,
                "cargo may download crates into the declared CARGO_HOME; RUSTUP_AUTO_INSTALL=0 disables toolchain installs",
            );
            all.package_manager = policy(
                Allow,
                NotEnforced,
                "rust-analyzer runs cargo metadata and check",
            );
            all.rust_build_scripts = policy(
                Allow,
                NotEnforced,
                "rust-analyzer scip exposes no way to disable build scripts",
            );
            all.rust_proc_macros = policy(
                Allow,
                NotEnforced,
                "rust-analyzer scip exposes no way to disable proc macros",
            );
        }
    }
    all
}

/// The descriptor's own generation types, so the table and the retained `generation` object
/// cannot drift apart.
pub use crate::semantic_batch::descriptor::{
    GenerationComponent as Component, GenerationRuntime as RuntimeEntry,
};

/// What a generated batch will assert versus observe, exactly as the
/// descriptor's `generation` records it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationTable {
    pub trust_profile: Option<TrustProfile>,
    pub runtime: Vec<RuntimeEntry>,
    pub observed: Vec<Component>,
    pub asserted: Vec<Component>,
}

impl GenerationTable {
    /// `observed` and `asserted` partition the seven components, and
    /// `runtime` is non-empty exactly when runtime is observed.
    pub fn is_consistent(&self) -> bool {
        let mut all: Vec<Component> = self
            .observed
            .iter()
            .chain(&self.asserted)
            .copied()
            .collect();
        all.sort();
        let sorted_unique_names = self.runtime.windows(2).all(|w| w[0].name < w[1].name);
        all == Component::ALL
            && self.runtime.is_empty() != self.observed.contains(&Component::Runtime)
            && sorted_unique_names
    }
}

fn split(observed: &[Component]) -> (Vec<Component>, Vec<Component>) {
    (
        Component::ALL
            .into_iter()
            .filter(|c| observed.contains(c))
            .collect(),
        Component::ALL
            .into_iter()
            .filter(|c| !observed.contains(c))
            .collect(),
    )
}

/// The table row for a Trellis run of `row`.
pub fn run_generation(row: &Row, resolution: &Resolution) -> GenerationTable {
    use Component::{Config, DependencyManifests, ProducerExecutable, ProducerVersion, Source};
    let node = resolution
        .runtime_executables()
        .into_iter()
        .find(|exe: &RuntimeExecutable| exe.name == "node");
    let mut observed = vec![Source, Config, DependencyManifests];
    let mut runtime = Vec::new();
    match row.target {
        Target::Stub => {}
        Target::Real(ProducerName::ScipTypescript) => {
            observed.extend([ProducerVersion, Component::Runtime]);
            runtime.extend(node.map(|exe| RuntimeEntry {
                name: exe.name,
                sha256: exe.sha256,
            }));
        }
        Target::Real(
            ProducerName::ScipJava | ProducerName::Pyrefly | ProducerName::RustAnalyzer,
        ) => {
            observed.extend([ProducerVersion, ProducerExecutable]);
        }
    }
    let (observed, asserted) = split(&observed);
    GenerationTable {
        trust_profile: Some(row.trust),
        runtime,
        observed,
        asserted,
    }
}

/// The table row for an owner-configured pickup: every component asserted.
pub fn pickup_generation() -> GenerationTable {
    let (observed, asserted) = split(&[]);
    GenerationTable {
        trust_profile: None,
        runtime: Vec::new(),
        observed,
        asserted,
    }
}
