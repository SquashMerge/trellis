//! The producer plan (§3.2) and status reply. Planning reads and hashes files
//! and reads the retained native revision; it executes nothing and creates no
//! state. `planSha256` is the SHA-256 of the plan's canonical bytes.

use super::detect::{self, Declared, Environment, Resolution};
use super::exec::Limits;
use super::profiles::{self, GenerationTable, Row, Rules, Stub, Target};
use super::settings::{Overrides, Setting};
use super::state::{RunRecord, StateDir};
use super::worktree::{self, PackageInputs, RetainedInputs};
use super::{PLAN_CHANGED, PRODUCER_UNAVAILABLE, ProducerName, TrustProfile};
use crate::model::IndexPin;
use crate::native_ids::canonical;
use crate::scip_admission::PinnedProducer;
use crate::semantic_batch::descriptor::SourceManifestHasher;
use crate::store::{NativeReader, Store};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const TIMEOUT_SECS: std::ops::RangeInclusive<u64> = 1..=14400;
pub const MEMORY_MIB: std::ops::RangeInclusive<u64> = 64..=65536;
pub const DEFAULT_TIMEOUT_SECS: u64 = 1800;
/// The memory bound of a run that names none, and the least one rust-analyzer gets.
pub const DEFAULT_MEMORY_MIB: u64 = 8192;
/// The most memory rust-analyzer gets by default (#1840).
const RUST_ANALYZER_MEMORY_MIB: u64 = 16384;

/// The memory bound of a run of `producer` that names none, on a machine with `machine_mib` of
/// memory (`None` when unknown). rust-analyzer gets half of the machine, from 8192 to 16384
/// (#1840); every other producer 8192, because a Node producer's heap follows the bound.
pub fn default_memory_mib(producer: &str, machine_mib: Option<u64>) -> u64 {
    if producer != ProducerName::RustAnalyzer.as_str() {
        return DEFAULT_MEMORY_MIB;
    }
    machine_mib.map_or(DEFAULT_MEMORY_MIB, |machine| {
        (machine / 2).clamp(DEFAULT_MEMORY_MIB, RUST_ANALYZER_MEMORY_MIB)
    })
}
/// Daemon operation payloads are closed and at most this large.
pub const MAX_PAYLOAD_BYTES: usize = 16 * 1024;
const MAX_EXECUTABLE_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LimitsRequest {
    pub timeout_secs: u64,
    #[serde(rename = "memoryMiB")]
    pub memory_mib: u64,
}

/// The `producer_plan` payload.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanRequest {
    pub version: u32,
    pub producer: String,
    pub trust_profile: TrustProfile,
    pub limits: LimitsRequest,
    pub executable: Option<String>,
    pub environment: Environment,
    /// Settings that replace the ones derived from the project (#717).
    #[serde(default)]
    pub settings: Overrides,
}

/// The `producer_status` payload.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatusRequest {
    pub version: u32,
    pub run_id: Option<String>,
    pub environment: Environment,
}

fn bounded<T: for<'de> Deserialize<'de>>(payload: &Value) -> Result<T> {
    ensure!(
        serde_json::to_vec(payload)?.len() <= MAX_PAYLOAD_BYTES,
        "invalid_request: producer payload too large"
    );
    serde_json::from_value(payload.clone())
        .map_err(|_| anyhow::anyhow!("invalid_request: producer options"))
}

impl PlanRequest {
    pub fn parse(payload: &Value) -> Result<Self> {
        let request: Self = bounded(payload)?;
        ensure!(request.version == 1, "invalid_request: producer version");
        ensure!(
            TIMEOUT_SECS.contains(&request.limits.timeout_secs)
                && MEMORY_MIB.contains(&request.limits.memory_mib),
            "invalid_request: producer limits"
        );
        if let Some(executable) = &request.executable {
            ensure!(
                executable.len() <= MAX_EXECUTABLE_BYTES && Path::new(executable).is_absolute(),
                "invalid_request: executable"
            );
        }
        request.environment.validate()?;
        request
            .settings
            .validate(&request.producer, request.trust_profile)?;
        Ok(request)
    }
}

impl StatusRequest {
    pub fn parse(payload: &Value) -> Result<Self> {
        let request: Self = bounded(payload)?;
        ensure!(request.version == 1, "invalid_request: producer version");
        request.environment.validate()?;
        Ok(request)
    }
}

/// The retained revision's identity and inputs a plan binds to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Basis {
    pub source_set_id: String,
    pub root_id: String,
    pub source_revision: String,
    pub source_manifest_hash: String,
    pub toolchain_hash: String,
    pub config_hash: String,
    pub dependency_hash: String,
    pub documents: u64,
    pub requested_documents: u64,
    /// The paths of the documents in the producer's languages, in inventory order.
    pub requested_paths: Vec<String>,
    pub inputs: RetainedInputs,
}

/// Read the basis of the selected native revision. `languages` counts the
/// documents the producer's artifact will cover.
pub fn read_basis(reader: &NativeReader<'_>, languages: &[&str]) -> Result<Basis> {
    let header = reader.header()?;
    let mut hasher = SourceManifestHasher::new(&header.source_set.id);
    let (mut documents, mut requested) = (0_u64, 0_u64);
    let mut requested_paths = Vec::new();
    let mut inventory = reader.inventory()?;
    while let Some(document) = inventory.next_document()? {
        hasher.push(
            &document.key.language,
            &document.key.path,
            &document.content_hash,
        );
        documents += 1;
        if languages.contains(&document.key.language.as_str()) {
            requested += 1;
            requested_paths.push(document.key.path.clone());
        }
    }
    Ok(Basis {
        source_set_id: header.source_set.id,
        root_id: header.source_set.root_id,
        source_revision: header.revision.id,
        source_manifest_hash: hasher.finish(),
        toolchain_hash: header.revision.toolchain_hash,
        config_hash: header.revision.config_hash,
        dependency_hash: header.revision.dependency_hash,
        documents,
        requested_documents: requested,
        requested_paths,
        inputs: RetainedInputs::read(reader)?,
    })
}

/// SHA-256 of the canonical bytes of `plan` (which carries no hash field).
pub fn plan_sha256(plan: &Value) -> String {
    hex::encode(Sha256::digest(canonical(plan)))
}

/// `plan` with its `planSha256` added.
pub fn with_hash(mut plan: Value) -> Value {
    let hash = plan_sha256(&plan);
    plan["planSha256"] = json!(hash);
    plan
}

fn encoding_name(code: u8) -> &'static str {
    match code {
        1 => "utf8",
        2 => "utf16",
        _ => "unicodeScalar",
    }
}

fn listed(files: &[worktree::Listed]) -> Value {
    files
        .iter()
        .map(|file| json!({"path": file.path, "sha256": file.sha256}))
        .collect()
}

/// Everything a plan is made of, resolved.
pub struct Parts<'a> {
    pub workspace: &'a str,
    pub row: Row,
    pub pin: &'a PinnedProducer,
    pub resolution: &'a Resolution,
    pub declared: &'a Declared,
    pub stub: Option<&'a Stub>,
    pub basis: &'a Basis,
    /// The row's worktree omissions and additions for this basis.
    pub rules: &'a Rules,
    /// The effective settings read from the project or overridden (#717).
    pub settings: &'a [Setting],
    pub limits: LimitsRequest,
    /// `<state dir>/runs/{runId}`: the literal placeholder stands for the
    /// run's ID.
    pub run_dir: &'a str,
}

/// The effective bounds of a run: the request's, over the defaults.
pub fn effective_limits(request: LimitsRequest) -> Limits {
    let limits = Limits::default();
    #[cfg(feature = "test-support")]
    let limits = limits.with_test_overrides();
    Limits {
        timeout: std::time::Duration::from_secs(request.timeout_secs),
        memory_bytes: request.memory_mib * 1024 * 1024,
        ..limits
    }
}

/// The plan's `producer` object.
fn producer_json(row: Row, pin: &PinnedProducer, resolution: &Resolution) -> Value {
    json!({
        "name": row.target.name(),
        "languages": row.target.languages(),
        "version": pin.version,
        "pinnedExecutableHash": pin.executable_hash,
        "positionEncoding": encoding_name(pin.position_encoding),
        "launcher": resolution.launcher.to_string_lossy(),
        "verification": {
            "method": resolution.verification.method,
            "observed": resolution.verification.observed,
            "result": "verified",
        },
    })
}

/// The plan's `limits` object.
fn limits_json(request: LimitsRequest) -> Value {
    let limits = effective_limits(request);
    json!({
        "timeoutSecs": request.timeout_secs,
        "memoryBytes": limits.memory_bytes,
        "memoryEnforcement": "sampled",
        "sampleMs": limits.sample.as_millis() as u64,
        "artifactBytes": limits.artifact_bytes,
        "logBytes": limits.log_bytes,
    })
}

/// The plan without its hash.
pub fn build(parts: &Parts<'_>) -> Value {
    let row = &parts.row;
    let run = parts.run_dir;
    let spec = profiles::command(
        row,
        parts.resolution,
        parts.declared,
        parts.stub,
        parts.pin,
        parts.rules,
        run,
        parts.limits.memory_mib,
    );
    let layout = worktree::layout(&parts.basis.inputs, parts.rules);
    let generation: GenerationTable = profiles::run_generation(row, parts.resolution);
    let caches: Vec<Value> = profiles::declared_caches(row, parts.declared)
        .into_iter()
        .map(|(name, path)| json!({"name": name, "path": path.to_string_lossy()}))
        .collect();
    // A run in the checkout (#1528) starts there; any other in its controlled worktree.
    let cwd = if profiles::runs_in_checkout(row) {
        parts.workspace.to_owned()
    } else {
        format!("{run}/worktree")
    };
    json!({
        "workspace": parts.workspace,
        "producer": producer_json(*row, parts.pin, parts.resolution),
        "trustProfile": row.trust,
        "command": {
            "argv": spec.argv,
            "cwd": cwd,
            "env": spec.env,
        },
        "settings": parts.settings,
        "runtimeExecutables": parts.resolution.runtime_executables(),
        "generation": generation,
        "inputs": {
            "sourceSetId": parts.basis.source_set_id,
            "rootId": parts.basis.root_id,
            "sourceRevision": parts.basis.source_revision,
            "sourceManifestHash": parts.basis.source_manifest_hash,
            "components": {
                "toolchainHash": parts.basis.toolchain_hash,
                "configHash": parts.basis.config_hash,
                "dependencyHash": parts.basis.dependency_hash,
            },
            "documents": {
                "total": parts.basis.documents,
                "requestedLanguages": row.target.languages(),
                "requested": parts.basis.requested_documents,
            },
            "config": listed(&layout.config),
            "dependencyManifests": listed(&layout.dependency_manifests),
            "omitted": layout
                .omitted
                .iter()
                .map(|(path, reason)| json!({"path": path, "reason": reason}))
                .collect::<Vec<_>>(),
            "generatedConfig": listed(&layout.generated),
            "declaredCaches": caches,
        },
        "policy": profiles::policies(row),
        "limits": limits_json(parts.limits),
        "output": {
            "runDirectory": run,
            "artifact": "out/index.scip",
            "publication": "semanticImportQueue",
        },
    })
}

/// `path` with its longest existing ancestor canonicalized, so a directory
/// not created yet is named as it will be once it is.
fn canonical_prefix(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut at = path;
    loop {
        if let Ok(resolved) = std::fs::canonicalize(at) {
            return missing
                .iter()
                .rev()
                .fold(resolved, |acc, part| acc.join(part));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                at = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// `<state dir>/runs/{runId}` with the state directory as it will exist once created.
pub fn run_dir_template(store: &Store) -> String {
    let (roots, identity) = store.state_topology();
    let state = canonical_prefix(&roots.producer_state_dir(identity));
    format!("{}/runs/{{runId}}", state.to_string_lossy())
}

fn resolve_for(
    target: Target,
    trust: TrustProfile,
    declared: &Declared,
    executable: Option<&Path>,
    stub: Option<&Stub>,
) -> Result<(PinnedProducer, Resolution)> {
    let pin = target
        .pin()
        .ok_or_else(|| anyhow::anyhow!("{PRODUCER_UNAVAILABLE}: producer is not pinned"))?;
    let resolution = detect::resolve(target, trust, &pin, declared, executable, stub)
        .map_err(detect::Unavailable::into_error)?;
    Ok((pin, resolution))
}

/// A plan's inputs, resolved and read but not yet rendered.
pub struct Prepared {
    pub row: Row,
    pub pin: PinnedProducer,
    pub resolution: Resolution,
    pub declared: Declared,
    pub basis: Basis,
    /// The row's rules, with a root `tsconfig.json` package `extends` resolved (#799) and the
    /// project's settings applied (#717).
    pub rules: Rules,
    /// Frozen package-only state, never installed in the authored rules or approval template.
    pub package_projects: Option<PackageInputs>,
    pub settings: Vec<Setting>,
    pub limits: LimitsRequest,
}

impl Prepared {
    /// The plan without its hash, with `run_dir` standing for the run directory.
    pub fn build(&self, store: &Store, stub: Option<&Stub>, run_dir: &str) -> Value {
        let mut value = build(&Parts {
            workspace: store.workspace_root(),
            row: self.row,
            pin: &self.pin,
            resolution: &self.resolution,
            declared: &self.declared,
            stub,
            basis: &self.basis,
            rules: &self.rules,
            settings: &self.settings,
            limits: self.limits,
            run_dir,
        });
        if let Some(packages) = &self.package_projects {
            value["inputs"]["packageProjects"] = packages.binding();
            let command = profiles::package_command(
                profiles::command(
                    &self.row,
                    &self.resolution,
                    &self.declared,
                    stub,
                    &self.pin,
                    &self.rules,
                    run_dir,
                    self.limits.memory_mib,
                ),
                run_dir,
                Some(packages),
            );
            value["command"]["argv"] = json!(command.argv);
        }
        value
    }
}

/// The hash an approval binds (#660): the plan's producer, trust, runtime, environment, limits
/// and generation, and nothing that follows the checkout (workspace, command, settings, inputs,
/// policy, output). A manual run's approval holds while those stay as they were approved.
pub fn template_sha256(prepared: &Prepared, environment: &Environment) -> String {
    let template = json!({
        "templateVersion": 1,
        "producer": producer_json(prepared.row, &prepared.pin, &prepared.resolution),
        "trustProfile": prepared.row.trust,
        "runtimeExecutables": prepared.resolution.runtime_executables(),
        "environment": environment,
        "limits": limits_json(prepared.limits),
        "generation": profiles::run_generation(&prepared.row, &prepared.resolution),
    });
    hex::encode(Sha256::digest(canonical(&template)))
}

/// The digest of a run's effective settings: each setting's name and value, in plan order
/// (#1416 rule 2). Where a setting came from does not enter it, so an override equal to the
/// derived value is the same setting.
pub(crate) fn settings_sha256(settings: &[Setting]) -> String {
    let effective: Vec<Value> = settings
        .iter()
        // This is a planning/report setting, not a compiler setting or an approval input.
        // In particular, an installed preset edit cannot turn derived settings into an
        // operator override or make the automatic owner due.
        .filter(|setting| {
            !matches!(
                setting.name,
                worktree::PACKAGE_SETTING | worktree::LINK_SETTING
            )
        })
        .map(|setting| json!({"name": setting.name, "value": setting.value}))
        .collect();
    hex::encode(Sha256::digest(canonical(&Value::Array(effective))))
}

/// [`settings_sha256`] of the settings an automatic run of `row` would use at `pin`: the ones
/// derived there, with no override (#1834). It reads the retained inputs, not the document
/// inventory: the document paths shape a run's generated files, never its settings.
pub(crate) fn derived_settings_sha256(store: &Store, pin: IndexPin, row: Row) -> Result<String> {
    let inputs = store.with_native_reader(pin, |reader| RetainedInputs::read(reader))?;
    let settings = settings_for(
        row,
        &mut profiles::rules(&row),
        &inputs,
        &[],
        Path::new(store.workspace_root()),
        &Overrides::default(),
    )?;
    Ok(settings_sha256(&settings))
}

fn link_setting(value: super::yarn_links::WorkspaceLinkSettings) -> Result<Setting> {
    Ok(Setting {
        name: worktree::LINK_SETTING,
        value: serde_json::to_value(value)?,
        source: super::settings::Source::Project,
        from: Vec::new(),
        detail: "captured workspace inputs and allowed Yarn settings".into(),
    })
}

/// The key of a run's kept build data (#1414), or `None` for a producer that keeps none: the
/// SHA-256 of everything that changes its build outputs. That is the producer pin and its
/// verified launcher, the toolchain, the trust profile, the runtime executables, the declared
/// caches (`RUSTUP_HOME`, `CARGO_HOME`) and the settings: the generated config (Cargo
/// features) and the settings' arguments. Limits, the workspace and the revision are not in it.
pub fn build_data_key(prepared: &Prepared) -> Option<String> {
    let row = prepared.row;
    if !profiles::keeps_build_data(&row) {
        return None;
    }
    let caches: Vec<Value> = profiles::declared_caches(&row, &prepared.declared)
        .into_iter()
        .map(|(name, path)| json!([name, path.to_string_lossy()]))
        .collect();
    let generated: Vec<Value> = prepared
        .rules
        .generated
        .iter()
        .map(|file| json!([file.path, hex::encode(Sha256::digest(&file.bytes))]))
        .collect();
    let key = json!({
        "keyVersion": 1,
        "producer": producer_json(row, &prepared.pin, &prepared.resolution),
        "toolchain": detect::rustup_toolchain(&prepared.pin),
        "trustProfile": row.trust,
        "runtimeExecutables": prepared.resolution.runtime_executables(),
        "caches": caches,
        "generated": generated,
        "args": prepared.rules.args,
    });
    Some(hex::encode(Sha256::digest(canonical(&key))))
}

/// The producer's settings, read from the retained root inputs (and, for a scip-typescript
/// package `extends`, the checkout's `node_modules`), with `overrides` replacing them.
/// `requested_paths` are the paths of the documents in the producer's languages.
pub(crate) fn settings_for(
    row: Row,
    rules: &mut Rules,
    inputs: &RetainedInputs,
    requested_paths: &[String],
    workspace: &Path,
    overrides: &Overrides,
) -> Result<Vec<Setting>> {
    use super::ProducerName::{Pyrefly, RustAnalyzer, ScipJava, ScipTypescript};
    match row.target {
        Target::Real(ScipTypescript) => {
            let project =
                super::tsconfig::apply(rules, inputs, workspace, overrides.typescript_project)?;
            let references = super::tsconfig::references(inputs, &project)?;
            super::tsconfig::cover_entry_projects(rules, inputs, &project, &references)?;
            Ok(vec![project, references])
        }
        Target::Real(RustAnalyzer) => {
            super::settings::rust(rules, inputs, overrides.cargo_features.as_deref())
        }
        Target::Real(Pyrefly) => {
            let settings = super::settings::python(rules, inputs, row.trust, overrides)?;
            super::settings::pyrefly_module_names(rules, requested_paths, inputs)?;
            Ok(settings)
        }
        Target::Real(ScipJava) => super::settings::java(
            rules,
            inputs,
            row.trust,
            overrides.java_build_tool,
            workspace,
        ),
        Target::Stub => Ok(Vec::new()),
    }
}

/// What scip-java's settings select at run time (#1510): the JDK of a declared Gradle
/// toolchain, and the `gradle` or `mvn` on the declared PATH whenever `java.buildLauncher` says
/// scip-java runs it (#1528): the checkout has no wrapper script, or one that is not executable.
/// That tool is resolved, hashed and listed in `runtimeExecutables`, or the plan is
/// `producer_unavailable`. Other producers' settings select nothing here.
pub(crate) fn java_runtime(
    settings: &[Setting],
    declared: &Declared,
    resolution: &mut Resolution,
) -> Result<(), detect::Unavailable> {
    let value = |name: &str| {
        settings
            .iter()
            .find(|setting| setting.name == name)
            .map(|setting| &setting.value)
    };
    if let Some(release) = value(super::settings::JAVA_TOOLCHAIN).and_then(Value::as_u64) {
        let release = u32::try_from(release).unwrap_or(u32::MAX);
        let jdk = detect::select_jdk(declared, Some(release))?;
        resolution.java = Some(jdk.java);
        resolution.java_home = Some(jdk.home);
    }
    match value(super::settings::JAVA_BUILD_LAUNCHER).and_then(Value::as_str) {
        Some("gradle") => {
            resolution.build_tool = Some(detect::resolve_build_tool("gradle", declared)?)
        }
        Some("mvn") => resolution.build_tool = Some(detect::resolve_build_tool("mvn", declared)?),
        _ => {}
    }
    Ok(())
}

/// Recheck, just before the producer starts, the `java.buildLauncher` the run's plan approved
/// (#1528). A trusted scip-java run builds in the checkout, where the wrapper and its companions
/// are live files that `planSha256` binds but the captured tree does not hold, so a `chmod` or
/// a rewrite after the plan was compared could change what runs. The setting is derived again
/// by the same rule, [`super::settings::build_launcher`], and must equal the approved one: the
/// launcher, the script's and companions' hashes and any optional companion's absence. When the
/// PATH's `gradle` or `mvn` is the launcher, it must still resolve to the approved tool: the
/// same path, hash and declared PATH directory, from which the child's PATH is built. Any
/// difference, including a launcher that now refuses, is `plan_changed`. Settings without the
/// setting (every other row) pass. A change between this recheck and the producer's exec is not
/// detected.
pub(crate) fn recheck_launcher(
    settings: &[Setting],
    resolution: &Resolution,
    declared: &Declared,
    workspace: &Path,
) -> Result<()> {
    use super::settings::{JAVA_BUILD_LAUNCHER, JavaBuildTool};
    let Some(approved) = settings.iter().find(|s| s.name == JAVA_BUILD_LAUNCHER) else {
        return Ok(());
    };
    let changed = || {
        anyhow::anyhow!(
            "{PLAN_CHANGED}: the Java build launcher changed after the plan was inspected"
        )
    };
    let tool = match settings
        .iter()
        .find(|s| s.name == "java.buildTool")
        .and_then(|s| s.value.as_str())
    {
        Some("Gradle") => JavaBuildTool::Gradle,
        Some("Maven") => JavaBuildTool::Maven,
        _ => return Err(changed()),
    };
    let now = super::settings::build_launcher(tool, workspace).map_err(|_| changed())?;
    ensure!(now == *approved, changed());
    let program = match now.value.as_str() {
        Some("gradle") => "gradle",
        Some("mvn") => "mvn",
        _ => return Ok(()),
    };
    let live = detect::resolve_build_tool(program, declared).map_err(|_| changed())?;
    // The whole tool: its name, canonical path, hash and the declared PATH directory it was
    // found in, from which the child's PATH is built.
    ensure!(resolution.build_tool.as_ref() == Some(&live), changed());
    Ok(())
}

/// Resolve and verify the producer and read the retained revision a plan binds to, and for
/// scip-typescript the configs a root `tsconfig.json` package `extends` reaches in the
/// checkout's `node_modules` (#799). Refusals and unavailable producers are typed errors;
/// nothing is created or executed.
pub fn prepare(store: &Store, request: &PlanRequest, stub: Option<&Stub>) -> Result<Prepared> {
    prepare_with_check(store, request, stub, &mut || Ok(()))
}

pub(crate) fn prepare_with_check(
    store: &Store,
    request: &PlanRequest,
    stub: Option<&Stub>,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Prepared> {
    check()?;
    let target = Target::parse(&request.producer, stub.is_some())
        .ok_or_else(|| anyhow::anyhow!("invalid_request: unknown producer"))?;
    let row = profiles::row(target, request.trust_profile)?;
    let declared = Declared::new(&request.environment)?;
    let executable = request.executable.as_deref().map(Path::new);
    let (pin, resolution) = resolve_for(target, row.trust, &declared, executable, stub)?;
    let baseline = store.index_baseline()?;
    let basis =
        store.with_native_reader(baseline, |reader| read_basis(reader, target.languages()))?;
    let mut rules = profiles::rules(&row);
    let mut settings = settings_for(
        row,
        &mut rules,
        &basis.inputs,
        &basis.requested_paths,
        Path::new(store.workspace_root()),
        &request.settings,
    )?;
    let package_projects = if target == Target::Real(ProducerName::ScipTypescript) {
        let members = super::package_projects::membership(&basis.inputs, check)?;
        let link_basis = store.with_native_reader(baseline, super::yarn_links::Basis::read)?;
        let mut built = super::yarn_links::build_workspace_links(
            &link_basis.inputs(Path::new(store.workspace_root()), &members),
        );
        let link_members = members.members.clone();
        let unsupported = if resolution.verification.observed != "0.4.0" {
            Some("producerVersion")
        } else if detect::scip_typescript_compiler(&resolution.launcher).as_deref() != Some("5.9.3")
        {
            Some("typescriptVersion")
        } else {
            None
        };
        // Another version runs as it would without the driver (#2058).
        let generated = unsupported.is_none() && settings[0].value == "generated";
        let packages = PackageInputs::new(super::package_projects::prepare_with_members(
            &basis.inputs,
            &rules,
            &settings[0],
            &settings[1],
            Path::new(store.workspace_root()),
            &resolution.verification.observed,
            &mut super::package_projects::Preparation {
                scripts: &basis.requested_paths,
                check,
            },
            members,
        )?)?;
        let mut packages = packages.with_generated_project(generated)?;
        if generated {
            rules
                .args
                .push((profiles::GENERATED_PROJECT_FLAG, "true".into()));
        }
        if built.links.as_ref().is_some_and(|links| {
            links.declared.values().all(BTreeMap::is_empty) && links.root_declared.is_empty()
        }) {
            built.disable(super::yarn_links::ReasonCode::NoDeclaration);
        }
        let reason = built.links.as_ref().and(unsupported);
        if packages.select_links(
            built.links.take().filter(|_| reason.is_none()),
            reason,
            link_members,
        )? {
            built.disable(super::yarn_links::ReasonCode::Limit);
        }
        settings.push(link_setting(built.settings)?);
        let mut package_setting = packages.plan.setting_value();
        if packages.active_links() {
            package_setting["workspaceLinksActive"] = json!(true);
        }
        settings.push(Setting {
            name: worktree::PACKAGE_SETTING,
            value: package_setting,
            source: super::settings::Source::Project,
            from: Vec::new(),
            detail: "captured workspace declarations and package configs".into(),
        });
        Some(packages)
    } else {
        None
    };
    let mut resolution = resolution;
    java_runtime(&settings, &declared, &mut resolution).map_err(detect::Unavailable::into_error)?;
    // A Maven build passes its home to Java, which needs a home it can quote (#1510).
    if settings
        .iter()
        .any(|setting| setting.name == "java.buildTool" && setting.value == "Maven")
    {
        profiles::maven_java_options(&declared)?;
    }
    Ok(Prepared {
        row,
        pin,
        resolution,
        declared,
        basis,
        rules,
        package_projects,
        settings,
        limits: request.limits,
    })
}

/// The plan for `request`, with `planSha256`.
pub fn plan(store: &Store, request: &PlanRequest, stub: Option<&Stub>) -> Result<Value> {
    let prepared = prepare(store, request, stub)?;
    let run_dir = run_dir_template(store);
    Ok(with_hash(prepared.build(store, stub, &run_dir)))
}

fn availability(result: &Result<Resolution, detect::Unavailable>) -> Value {
    match result {
        Ok(_) => json!({"result": "available", "reason": null}),
        Err(reason) => json!({"result": "unavailable", "reason": reason.0}),
    }
}

fn last_run(record: &RunRecord) -> Value {
    json!({
        "runId": record.run_id,
        "trustProfile": record.trust_profile,
        "state": record.state,
        "outcome": record.outcome,
        "errorCode": record.error_code,
        "planSha256": record.plan_sha256,
        "sourceRevision": record.source_revision,
        "createdAt": record.created_at,
        "origin": record.origin,
        "finishedAt": record.finished_at,
        "groupStatus": record.group_status,
        "failure": record.failure,
    })
}

#[cfg(all(test, feature = "test-support"))]
mod workspace_link_settings_tests {
    use super::*;
    use crate::{
        capture::Capture,
        indexer::{IndexOptions, index_workspace_bundle},
        model::CancelFlag,
    };
    use std::fs;

    fn indexed() -> (tempfile::TempDir, tempfile::TempDir, Store) {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        for (path, text) in [
            ("package.json", r#"{"name":"root","workspaces":["a","b"]}"#),
            ("tsconfig.json", r#"{"files":["a/use.ts"]}"#),
            (
                "a/package.json",
                r#"{"name":"a","dependencies":{"b":"workspace:*"}}"#,
            ),
            (
                "a/use.ts",
                "import {who} from 'b'; export function use(){ return who(); }\n",
            ),
            (
                "b/package.json",
                r#"{"name":"b","version":"1.0.0","main":"index.ts"}"#,
            ),
            ("b/index.ts", "export function who(){ return 1; }\n"),
            (".yarnrc.yml", "nodeLinker: node-modules\n"),
            (
                "yarn.lock",
                "__metadata:\n  version: 10\n\n\"a@workspace:a\":\n  resolution: \"a@workspace:a\"\n  dependencies:\n    b: \"workspace:*\"\n\n\"b@workspace:*, b@workspace:b\":\n  resolution: \"b@workspace:b\"\n",
            ),
        ] {
            let path = workspace.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let root = fs::canonicalize(workspace.path()).unwrap();
        let store = crate::testing::retry_admission(|| Store::open_for_tests(state.path(), &root));
        let cancel = CancelFlag::default();
        let (graph, native, capture) =
            index_workspace_bundle(&IndexOptions::new(root), store.root_id(), &cancel, |_| {})
                .unwrap();
        let leader = store.publication_for_tests().unwrap();
        let expected = store.index_baseline().unwrap();
        store
            .publish_native(&graph, &capture, &native, &leader, expected, &cancel)
            .unwrap();
        (state, workspace, store)
    }

    #[test]
    fn manual_and_automatic_workspace_settings_share_inputs() {
        let (_state, _workspace, store) = indexed();
        let pin = store.index_baseline().unwrap();
        let row = profiles::row(
            Target::Real(ProducerName::ScipTypescript),
            TrustProfile::Restricted,
        )
        .unwrap();
        let digest = derived_settings_sha256(&store, pin, row).unwrap();
        let common = store
            .with_native_reader(pin, super::super::yarn_links::Basis::read)
            .unwrap();
        for languages in [&["typescript"][..], &["rust"][..], &[][..]] {
            let basis = store
                .with_native_reader(pin, |reader| read_basis(reader, languages))
                .unwrap();
            let members =
                super::super::package_projects::membership(&basis.inputs, &mut || Ok(())).unwrap();
            let inputs = common.inputs(Path::new(store.workspace_root()), &members);
            let built = super::super::yarn_links::build_workspace_links(&inputs);
            assert!(built.links.is_some());
            assert_eq!(
                built.settings,
                super::super::yarn_links::workspace_link_settings(&inputs)
            );
            let mut settings = settings_for(
                row,
                &mut profiles::rules(&row),
                &basis.inputs,
                &basis.requested_paths,
                Path::new(store.workspace_root()),
                &Overrides::default(),
            )
            .unwrap();
            settings.push(link_setting(built.settings).unwrap());
            assert_eq!(settings_sha256(&settings), digest);
        }
    }

    #[test]
    fn a_capture_from_another_revision_cannot_prove_a_relied_on_miss() {
        let (_state, _workspace, store) = indexed();
        let pin = store.index_baseline().unwrap();
        let basis = store
            .with_native_reader(pin, |reader| read_basis(reader, &["typescript"]))
            .unwrap();
        let options = store.recorded_index_options().unwrap().unwrap();
        let prove = |capture: &Capture| {
            super::super::yarn_links::check_relied_on_for_basis(
                capture,
                Path::new(store.workspace_root()),
                &basis.root_id,
                &basis.source_revision,
                &[(
                    "generated/missing".into(),
                    super::super::package_projects::v2::PathKind::Folder,
                )],
            )
            .unwrap()
        };
        let capture = Capture::admit(&options, &CancelFlag::default(), &|_| {}).unwrap();
        assert!(prove(&capture));
        fs::write(
            Path::new(store.workspace_root()).join("b/index.ts"),
            "export function who(){ return 2; }\n",
        )
        .unwrap();
        let changed = Capture::admit(&options, &CancelFlag::default(), &|_| {}).unwrap();
        assert!(
            !prove(&changed),
            "an unrelated source edit must invalidate the capture proof"
        );
    }
}

/// `restricted` or `trusted` when the newest run of the producer imported
/// under that profile; otherwise the producer is imported-only.
fn mode(last: Option<&RunRecord>) -> Value {
    match last {
        Some(record) if record.outcome.as_deref() == Some("imported") => {
            json!(record.trust_profile)
        }
        _ => json!("importedOnly"),
    }
}

/// The status reply: detection, trust-profile availability and mode per
/// producer, and one run's record when `runId` is given. `activeRun` and `pickup` are
/// filled by their owners.
pub fn status(store: &Store, request: &StatusRequest, stub: Option<&Stub>) -> Result<Value> {
    let declared = Declared::new(&request.environment)?;
    // One snapshot for the pin and its header: the first publication after a rebuild
    // cannot pair a stale revision-0 pin with the new head (#731).
    let head = match store.with_baseline_native_reader(|reader| Ok(reader.header()?.revision.id)) {
        Ok((pin, read)) => match read {
            Ok(revision) => Some(json!({
                "sourceRevision": revision,
                "indexGeneration": pin.index_generation.to_string(),
                "indexRevision": pin.index_revision,
            })),
            // The store refuses with this typed error only after validating the exact
            // empty v8 bootstrap a rebuilt index starts from: nothing is published yet,
            // so there is no head (#704). A partial or corrupt bootstrap keeps its refusal.
            Err(error)
                if pin.index_revision == 0
                    && error
                        .downcast_ref::<crate::store::topology::IndexNotReady>()
                        .is_some() =>
            {
                None
            }
            Err(error) => return Err(error),
        },
        Err(error) if error.to_string().starts_with("index_not_ready") => None,
        Err(error) => return Err(error),
    };
    let (roots, identity) = store.state_topology();
    let runs = match StateDir::existing(roots, identity)? {
        Some(state) => state.runs()?,
        None => Vec::new(),
    };
    let producers: Vec<Value> = Target::all(stub.is_some())
        .into_iter()
        .map(|target| {
            let pin = target.pin();
            let base = match &pin {
                Some(pin) => detect::resolve_base(target, pin, &declared, None, stub),
                None => Err(detect::Unavailable(
                    "producer is not pinned".into(),
                    detect::UnavailableKind::Unverifiable,
                )),
            };
            let trust = |trust: TrustProfile| -> Value {
                if let Some(reason) = profiles::refusal(target, trust) {
                    return json!({"result": super::PROFILE_UNSUPPORTED, "reason": reason});
                }
                match (&pin, &base) {
                    (Some(pin), Ok(_))
                        if target == Target::Real(super::ProducerName::Pyrefly)
                            && trust == TrustProfile::Trusted =>
                    {
                        availability(&detect::resolve(target, trust, pin, &declared, None, stub))
                    }
                    _ => availability(&base),
                }
            };
            let last = runs.iter().find(|record| record.producer == target.name());
            // The newest imported run's coverage, with its low-coverage warning (#1511).
            let coverage = runs
                .iter()
                .find(|record| {
                    record.producer == target.name()
                        && record.outcome.as_deref() == Some("imported")
                })
                .and_then(|record| record.coverage.clone());
            json!({
                "name": target.name(),
                "languages": target.languages(),
                "detection": availability(&base),
                "trustProfiles": {
                    "restricted": trust(TrustProfile::Restricted),
                    "trusted": trust(TrustProfile::Trusted),
                },
                "mode": mode(last),
                "lastRun": last.map(last_run),
                "coverage": coverage,
                "pickup": null,
            })
        })
        .collect();
    let mut reply = json!({
        "workspace": store.workspace_root(),
        "head": head,
        "activeRun": null,
        "producers": producers,
    });
    if let Some(run_id) = &request.run_id {
        let record = match StateDir::existing(roots, identity)? {
            Some(state) => state.read_run_record(run_id)?,
            None => None,
        };
        let record = record.ok_or_else(|| anyhow::anyhow!("{}: run", super::NOT_FOUND))?;
        reply["run"] = serde_json::to_value(record)?;
    }
    Ok(reply)
}
