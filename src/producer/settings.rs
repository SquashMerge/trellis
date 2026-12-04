//! Producer settings read from the project's own configuration (#717). A plan derives each
//! setting from the retained root inputs, read-only, bounded and executing nothing, and lists
//! it with its source; an explicit override on `producer plan` and `producer run` replaces the
//! derived value. Unparseable or contradictory project config is the typed
//! `producer_config_unresolved` refusal, never a silent fallback.
//!
//! rust-analyzer: `cargo.features` is the union of the `required-features` of every workspace
//! member's `[[bin]]`, `[[test]]`, `[[bench]]` and `[[example]]` targets, so the code they gate
//! is analyzed. Nothing else is turned on: never all features, so a platform feature such as
//! `metal` stays off. The workspace members are recorded with it.
//!
//! Pyrefly: `--report-scip-project-name` and `--report-scip-project-version` from the root
//! `pyproject.toml` the way Pyrefly infers them itself (`[project]`, then `[tool.poetry]` for a
//! key `[project]` lacks), else the root `setup.cfg`, in the trusted profile, whose worktree
//! holds those files (#717, #1506).
//!
//! scip-java: the build tool scip-java detects from the retained root build files and
//! `lsif-java.json`, in the trusted profile; two build tools together are contradictory. A
//! trusted Gradle or Maven run also gets the checkout's wrapper, or else the `gradle` or `mvn`
//! on the declared PATH, and a Gradle run the JDK its root build file's toolchain declares
//! (#1510).

use super::TrustProfile;
use super::profiles::{Generated, Rules};
use super::tsconfig::CONFIG_UNRESOLVED;
use super::worktree::{RetainedInputs, RootInput};
use crate::scip_raw::python_identifier as identifier;
use anyhow::{Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The rust-analyzer config a run gets when it enables features, under the run directory.
pub const RUST_ANALYZER_CONFIG: &str = "producer-config/rust-analyzer.json";
/// The most features one plan enables, derived or overridden.
pub const MAX_FEATURES: usize = 256;
const MAX_FEATURE_BYTES: usize = 128;
const ROOT_MANIFEST: &str = "Cargo.toml";
const TARGET_TABLES: [&str; 4] = ["bin", "test", "bench", "example"];
/// Pyrefly's `--report-scip-project-name` when nothing else sets it.
pub const PYTHON_PROJECT_NAME: &str = "trellis-workspace";
/// Pyrefly's `--report-scip-project-version` when nothing else sets it, so the project's
/// symbols name a version.
pub const PYTHON_PROJECT_VERSION: &str = "0";
/// The module names Pyrefly checks unimportable files under, under the run directory (#1506).
pub const PYREFLY_MODULE_NAMES: &str = "producer-config/pyrefly-module-names.json";
/// The Pyrefly flag each module root is passed as (#1506).
pub const PYREFLY_SEARCH_PATH: &str = "--search-path";
/// The Pyrefly flags the two Python settings are passed as.
pub const PYTHON_PROJECT_NAME_FLAG: &str = "--report-scip-project-name";
pub const PYTHON_PROJECT_VERSION_FLAG: &str = "--report-scip-project-version";
const PYPROJECT: &str = "pyproject.toml";
const SETUP_CFG: &str = "setup.cfg";
const MAX_PYTHON_VALUE_BYTES: usize = 256;
/// The root files by which scip-java detects Maven. It detects Gradle by
/// `build.gradle`, `build.gradle.kts` or `settings.gradle`; neither `settings.gradle.kts` nor
/// `gradle.properties` alone selects Gradle (probed against the pinned launcher).
const MAVEN_FILES: [&str; 1] = ["pom.xml"];
const GRADLE_FILES: [&str; 3] = ["build.gradle", "build.gradle.kts", "settings.gradle"];
/// scip-java detects its SCIP build tool by a root `lsif-java.json`, beside any other
/// build tool it detects (probed with `--build-tool trellis-probe`, #717).
const SCIP_FILES: [&str; 1] = ["lsif-java.json"];

/// A build tool scip-java runs in the trusted profile, by the name its `--build-tool` takes.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum JavaBuildTool {
    Maven,
    Gradle,
    /// scip-java's own build tool, configured by `lsif-java.json`.
    Scip,
}

impl JavaBuildTool {
    /// scip-java's own name for the tool.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Maven => "Maven",
            Self::Gradle => "Gradle",
            Self::Scip => "SCIP",
        }
    }

    fn files(self) -> &'static [&'static str] {
        match self {
            Self::Maven => &MAVEN_FILES,
            Self::Gradle => &GRADLE_FILES,
            Self::Scip => &SCIP_FILES,
        }
    }
}

/// The scip-typescript project config a run uses.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum TsProject {
    #[serde(rename = "tsconfig.json")]
    Tsconfig,
    #[serde(rename = "jsconfig.json")]
    Jsconfig,
    /// The Trellis-generated tsconfig (#652), whatever the checkout holds.
    #[serde(rename = "generated")]
    Generated,
}

impl TsProject {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tsconfig => "tsconfig.json",
            Self::Jsconfig => "jsconfig.json",
            Self::Generated => "generated",
        }
    }
}

/// Explicit settings from `producer plan` and `producer run`: each replaces the derived value.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Overrides {
    pub cargo_features: Option<Vec<String>>,
    pub typescript_project: Option<TsProject>,
    pub python_project_name: Option<String>,
    pub python_project_version: Option<String>,
    pub java_build_tool: Option<JavaBuildTool>,
}

impl Overrides {
    /// Each override is bounded and applies to one producer only; the build tool applies to
    /// the trusted profile only, since the restricted one omits the build files.
    pub fn validate(&self, producer: &str, trust: TrustProfile) -> Result<()> {
        if let Some(features) = &self.cargo_features {
            ensure!(
                producer == super::ProducerName::RustAnalyzer.as_str(),
                "invalid_request: cargoFeatures applies to rust-analyzer only"
            );
            ensure!(
                features.len() <= MAX_FEATURES && features.iter().all(|f| valid_feature(f)),
                "invalid_request: cargoFeatures"
            );
        }
        if self.typescript_project.is_some() {
            ensure!(
                producer == super::ProducerName::ScipTypescript.as_str(),
                "invalid_request: typescriptProject applies to scip-typescript only"
            );
        }
        let python = producer == super::ProducerName::Pyrefly.as_str();
        if let Some(name) = &self.python_project_name {
            ensure!(
                python,
                "invalid_request: pythonProjectName applies to pyrefly only"
            );
            ensure!(
                valid_python_name(name),
                "invalid_request: pythonProjectName"
            );
        }
        if let Some(version) = &self.python_project_version {
            ensure!(
                python,
                "invalid_request: pythonProjectVersion applies to pyrefly only"
            );
            ensure!(
                valid_python_version(version),
                "invalid_request: pythonProjectVersion"
            );
        }
        if self.java_build_tool.is_some() {
            ensure!(
                producer == super::ProducerName::ScipJava.as_str(),
                "invalid_request: javaBuildTool applies to scip-java only"
            );
            ensure!(
                trust == TrustProfile::Trusted,
                "invalid_request: javaBuildTool applies to the trusted profile only"
            );
        }
        Ok(())
    }
}

/// Where a setting's value came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    /// Read from the project's own files, listed in `from`.
    Project,
    /// Given explicitly on the command.
    Override,
    /// Nothing in the project sets it.
    Default,
}

/// A project file a setting was read from, with its retained content hash.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Origin {
    pub path: String,
    pub sha256: String,
}

impl Origin {
    pub fn of(input: &RootInput) -> Self {
        Self {
            path: input.path.clone(),
            sha256: input.sha256(),
        }
    }
}

/// One effective setting, as the plan lists it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Setting {
    pub name: &'static str,
    pub value: Value,
    pub source: Source,
    pub from: Vec<Origin>,
    pub detail: String,
}

fn unresolved(reason: impl std::fmt::Display) -> anyhow::Error {
    let reason: String = reason.to_string().chars().take(400).collect();
    anyhow!("{CONFIG_UNRESOLVED}: {reason}")
}

/// A Cargo feature name, optionally `dep/feature` or `dep?/feature`, by Cargo's own rule
/// (`validate_feature_name`, Cargo 1.99): the first character is a Unicode XID start
/// character, `_` or an ASCII digit, and each other one is a Unicode XID continue character,
/// `-`, `+` or `.`. No such name holds a control character, whitespace, `,` or `/`, so the
/// `pkg/feature` form, a cargo `--features` list and the JSON config read it the same way.
/// The dependency part of `dep/feature` is checked with the same rule.
pub fn valid_feature(feature: &str) -> bool {
    let part = |part: &str| {
        let mut chars = part.chars();
        chars.next().is_some_and(|first| {
            unicode_ident::is_xid_start(first) || first == '_' || first.is_ascii_digit()
        }) && chars.all(|ch| unicode_ident::is_xid_continue(ch) || matches!(ch, '-' | '+' | '.'))
    };
    feature.len() <= MAX_FEATURE_BYTES
        && match feature.split_once('/') {
            None => part(feature),
            Some((dep, name)) => part(dep.strip_suffix('?').unwrap_or(dep)) && part(name),
        }
}

/// A Cargo manifest's directory (`""` for the root), when `path` names one.
fn manifest_dir(path: &str) -> Option<&str> {
    match path.strip_suffix(ROOT_MANIFEST)? {
        "" => Some(""),
        dir => dir.strip_suffix('/'),
    }
}

fn parse_toml(input: &RootInput) -> Result<toml::Table> {
    let path = &input.path;
    if input.bytes == crate::skipped_config::PLACEHOLDER {
        return Err(unresolved(format!(
            "{path} is over the config input cap and was not read"
        )));
    }
    let text = std::str::from_utf8(&input.bytes)
        .map_err(|_| unresolved(format!("{path} is not UTF-8")))?;
    toml::from_str(text).map_err(|_| unresolved(format!("{path} is not valid TOML")))
}

fn table<'a>(parent: &'a toml::Table, key: &str, path: &str) -> Result<Option<&'a toml::Table>> {
    match parent.get(key) {
        None => Ok(None),
        Some(toml::Value::Table(table)) => Ok(Some(table)),
        Some(_) => Err(unresolved(format!("{path}: {key} is not a table"))),
    }
}

fn strings(value: Option<&toml::Value>, what: &str, path: &str) -> Result<Vec<String>> {
    let invalid = || unresolved(format!("{path}: {what} is not an array of strings"));
    match value {
        None => Ok(Vec::new()),
        Some(toml::Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned).ok_or_else(invalid))
            .collect(),
        Some(_) => Err(invalid()),
    }
}

/// `pattern` as a workspace-relative directory: `./` and a trailing `/` dropped; `None` when it
/// leaves the checkout, which holds no such member.
fn member_pattern(pattern: &str) -> Option<String> {
    let trimmed = pattern.trim_start_matches("./").trim_end_matches('/');
    let outside = trimmed.starts_with('/') || trimmed.split('/').any(|part| part == "..");
    (!outside).then(|| trimmed.to_owned())
}

/// The package manifests of the workspace, by directory: the root package, and each nested
/// manifest that `[workspace] members` matches and `exclude` does not.
fn members<'a>(
    root: &toml::Table,
    manifests: &BTreeMap<&'a str, &'a RootInput>,
) -> Result<(Vec<&'a str>, String)> {
    let mut members = Vec::new();
    if root.contains_key("package") {
        members.push("");
    }
    let Some(workspace) = table(root, "workspace", ROOT_MANIFEST)? else {
        return Ok((
            members,
            "the root package; the root Cargo.toml has no [workspace]".into(),
        ));
    };
    let patterns = strings(
        workspace.get("members"),
        "[workspace] members",
        ROOT_MANIFEST,
    )?;
    let exclude = strings(
        workspace.get("exclude"),
        "[workspace] exclude",
        ROOT_MANIFEST,
    )?;
    let mut set = globset::GlobSetBuilder::new();
    for pattern in patterns
        .iter()
        .filter_map(|pattern| member_pattern(pattern))
    {
        let glob = globset::GlobBuilder::new(&pattern)
            .literal_separator(true)
            .build()
            .map_err(|_| {
                unresolved(format!(
                    "Cargo.toml: [workspace] member {pattern:?} is not a valid glob"
                ))
            })?;
        set.add(glob);
    }
    let set = set
        .build()
        .map_err(|_| unresolved("Cargo.toml: [workspace] members"))?;
    let excluded: Vec<String> = exclude
        .iter()
        .filter_map(|path| member_pattern(path))
        .collect();
    for dir in manifests.keys().filter(|dir| !dir.is_empty()) {
        let out = excluded
            .iter()
            .any(|path| *dir == path.as_str() || dir.starts_with(&format!("{path}/")));
        if set.is_match(dir) && !out {
            members.push(*dir);
        }
    }
    let detail = format!(
        "[workspace] members {patterns:?}{} of the root Cargo.toml, matched against the retained manifests",
        if exclude.is_empty() {
            String::new()
        } else {
            format!(" without exclude {exclude:?}")
        }
    );
    Ok((members, detail))
}

/// Whether `package` declares `feature`: a `[features]` key, or the implicit feature of an
/// optional dependency. As in Cargo, a dependency has no implicit feature once any `[features]`
/// value names it as `dep:<name>`.
fn declares(package: &toml::Table, feature: &str) -> bool {
    let features = package.get("features").and_then(toml::Value::as_table);
    if features.is_some_and(|features| features.contains_key(feature)) {
        return true;
    }
    let explicit = format!("dep:{feature}");
    let suppressed = features.is_some_and(|features| {
        features.values().any(|values| {
            values
                .as_array()
                .is_some_and(|values| values.iter().any(|value| value.as_str() == Some(&explicit)))
        })
    });
    if suppressed {
        return false;
    }
    let optional = |deps: Option<&toml::Value>| {
        deps.and_then(toml::Value::as_table)
            .and_then(|deps| deps.get(feature))
            .and_then(toml::Value::as_table)
            .and_then(|dep| dep.get("optional"))
            .and_then(toml::Value::as_bool)
            == Some(true)
    };
    let kinds = |table: &toml::Table| {
        optional(table.get("dependencies")) || optional(table.get("build-dependencies"))
    };
    kinds(package)
        || package
            .get("target")
            .and_then(toml::Value::as_table)
            .is_some_and(|targets| {
                targets
                    .values()
                    .filter_map(toml::Value::as_table)
                    .any(kinds)
            })
}

/// One member package: its name and the features its targets require, each with the target
/// that requires it.
fn required_features(
    input: &RootInput,
    manifest: &toml::Table,
) -> Result<(String, Vec<(String, String)>)> {
    let path = input.path.as_str();
    let package = table(manifest, "package", path)?
        .ok_or_else(|| unresolved(format!("{path} is a workspace member without [package]")))?;
    let name = package
        .get("name")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| unresolved(format!("{path}: [package] name is not a string")))?
        .to_owned();
    let mut required = Vec::new();
    for kind in TARGET_TABLES {
        let targets = match manifest.get(kind) {
            None => continue,
            Some(toml::Value::Array(targets)) => targets,
            Some(_) => {
                return Err(unresolved(format!(
                    "{path}: {kind} is not an array of tables"
                )));
            }
        };
        for target in targets {
            let target = target
                .as_table()
                .ok_or_else(|| unresolved(format!("{path}: {kind} is not an array of tables")))?;
            let label = match target.get("name").and_then(toml::Value::as_str) {
                Some(target) => format!("[[{kind}]] {target}"),
                None => format!("[[{kind}]]"),
            };
            for feature in strings(
                target.get("required-features"),
                &format!("{label} required-features"),
                path,
            )? {
                if !valid_feature(&feature) {
                    return Err(unresolved(format!(
                        "{path}: {label} requires {:?}, which is not a Cargo feature name",
                        feature.chars().take(64).collect::<String>()
                    )));
                }
                if !feature.contains('/') && !declares(manifest, &feature) {
                    return Err(unresolved(format!(
                        "{path}: {label} requires feature {feature:?}, which [features] does not declare"
                    )));
                }
                required.push((feature, format!("{label} in {path}")));
            }
        }
    }
    Ok((name, required))
}

/// rust-analyzer's settings: `cargo.features` and the workspace members. Enabled features are
/// written to the run's rust-analyzer config, which the command passes with `--config-path`.
pub fn rust(
    rules: &mut Rules,
    inputs: &RetainedInputs,
    overridden: Option<&[String]>,
) -> Result<Vec<Setting>> {
    let mut manifests: BTreeMap<&str, &RootInput> = BTreeMap::new();
    for input in &inputs.config {
        if let Some(dir) = manifest_dir(&input.path) {
            manifests.entry(dir).or_insert(input);
        }
    }
    let mut settings = Vec::new();
    let mut derived: Option<(Vec<String>, Vec<Origin>, String)> = None;
    if let Some(root) = manifests.get("").copied() {
        let root_table = parse_toml(root)?;
        let (dirs, members_detail) = members(&root_table, &manifests)?;
        let mut packages = Vec::new();
        for dir in &dirs {
            let input = manifests[dir];
            let manifest = if dir.is_empty() {
                root_table.clone()
            } else {
                parse_toml(input)?
            };
            packages.push((input, manifest));
        }
        if overridden.is_none() {
            let single = packages.len() == 1;
            let mut features = BTreeSet::new();
            let mut origins = BTreeMap::new();
            let mut reasons = Vec::new();
            for (input, manifest) in &packages {
                let (name, required) = required_features(input, manifest)?;
                for (feature, reason) in required {
                    let qualified = if single || feature.contains('/') {
                        feature
                    } else {
                        format!("{name}/{feature}")
                    };
                    origins.insert(input.path.clone(), Origin::of(input));
                    reasons.push(format!("{qualified}: required-features of {reason}"));
                    features.insert(qualified);
                    if features.len() > MAX_FEATURES {
                        return Err(unresolved(format!(
                            "the workspace requires more than {MAX_FEATURES} features"
                        )));
                    }
                }
            }
            reasons.dedup();
            let detail = if reasons.is_empty() {
                "no workspace target has required-features".to_owned()
            } else {
                reasons.join("; ")
            };
            derived = Some((
                features.into_iter().collect(),
                origins.into_values().collect(),
                detail,
            ));
        }
        settings.push(Setting {
            name: "cargo.workspaceMembers",
            value: json!(
                dirs.iter()
                    .map(|dir| if dir.is_empty() { "." } else { dir })
                    .collect::<Vec<_>>()
            ),
            source: Source::Project,
            from: vec![Origin::of(root)],
            detail: members_detail,
        });
    }
    let features = match (overridden, derived) {
        (Some(features), _) => {
            let features: BTreeSet<&String> = features.iter().collect();
            Setting {
                name: "cargo.features",
                value: json!(features),
                source: Source::Override,
                from: Vec::new(),
                detail: "given with --cargo-features; it replaces the derived features".into(),
            }
        }
        (None, Some((features, from, detail))) if !features.is_empty() => Setting {
            name: "cargo.features",
            value: json!(features),
            source: Source::Project,
            from,
            detail,
        },
        (None, derived) => Setting {
            name: "cargo.features",
            value: json!([]),
            source: Source::Default,
            from: Vec::new(),
            detail: derived.map_or_else(
                || "no root Cargo.toml; default features only".to_owned(),
                |(_, _, detail)| format!("{detail}; default features only"),
            ),
        },
    };
    let enabled = features.value.as_array().is_some_and(|f| !f.is_empty());
    if enabled {
        rules.generated.push(Generated {
            path: RUST_ANALYZER_CONFIG.into(),
            bytes: serde_json::to_vec(&json!({"cargo": {"features": features.value}}))?,
            default_only: false,
            executable: false,
        });
    }
    settings.insert(0, features);
    Ok(settings)
}

/// A Python project name by the core metadata rule (PEP 508): ASCII letters, digits, `.`, `_`
/// and `-`, starting and ending with a letter or digit, at most 256 bytes.
pub fn valid_python_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let edge = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_alphanumeric);
    name.len() <= MAX_PYTHON_VALUE_BYTES
        && edge(bytes.first())
        && edge(bytes.last())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// One part of a PEP 440 version: every offset it can end at when it starts at `at`.
type VersionPart = fn(&[u8], usize) -> Vec<usize>;

fn digits(bytes: &[u8], at: usize) -> Option<usize> {
    let end = at
        + bytes[at..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
    (end > at).then_some(end)
}

fn separator(bytes: &[u8], at: usize) -> Vec<usize> {
    let mut ends = vec![at];
    if matches!(bytes.get(at), Some(b'-' | b'_' | b'.')) {
        ends.push(at + 1);
    }
    ends
}

/// `[-_.]? label [-_.]? digits?` for any of `labels`, or nothing.
fn labelled(bytes: &[u8], at: usize, labels: &[&str]) -> Vec<usize> {
    let mut ends = vec![at];
    for start in separator(bytes, at) {
        for label in labels {
            if bytes[start..].starts_with(label.as_bytes()) {
                for number in separator(bytes, start + label.len()) {
                    ends.push(number);
                    ends.extend(digits(bytes, number));
                }
            }
        }
    }
    ends
}

const VERSION_PARTS: [VersionPart; 7] = [
    // `v?`
    |bytes, at| {
        let mut ends = vec![at];
        if bytes.get(at) == Some(&b'v') {
            ends.push(at + 1);
        }
        ends
    },
    // `([0-9]+!)?`
    |bytes, at| {
        let mut ends = vec![at];
        if let Some(end) = digits(bytes, at).filter(|end| bytes.get(*end) == Some(&b'!')) {
            ends.push(end + 1);
        }
        ends
    },
    // `[0-9]+(\.[0-9]+)*`
    |bytes, at| {
        let mut ends = Vec::new();
        let mut next = digits(bytes, at);
        while let Some(end) = next {
            ends.push(end);
            next = (bytes.get(end) == Some(&b'.'))
                .then(|| digits(bytes, end + 1))
                .flatten();
        }
        ends
    },
    |bytes, at| {
        labelled(
            bytes,
            at,
            &["alpha", "a", "beta", "b", "preview", "pre", "c", "rc"],
        )
    },
    // `-[0-9]+` or `[-_.]? (post|rev|r) [-_.]? [0-9]*`
    |bytes, at| {
        let mut ends = labelled(bytes, at, &["post", "rev", "r"]);
        if bytes.get(at) == Some(&b'-') {
            ends.extend(digits(bytes, at + 1));
        }
        ends
    },
    |bytes, at| labelled(bytes, at, &["dev"]),
    // `(\+[a-z0-9]+([-_.][a-z0-9]+)*)?`
    |bytes, at| {
        let mut ends = vec![at];
        if bytes.get(at) != Some(&b'+') {
            return ends;
        }
        let segment = |at: usize| {
            let end = at
                + bytes[at..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric())
                    .count();
            (end > at).then_some(end)
        };
        let mut next = segment(at + 1);
        while let Some(end) = next {
            ends.push(end);
            next = matches!(bytes.get(end), Some(b'-' | b'_' | b'.'))
                .then(|| segment(end + 1))
                .flatten();
        }
        ends
    },
];

/// A PEP 440 version, as `packaging`'s `VERSION_PATTERN` matches it (case-insensitively),
/// without the surrounding whitespace that pattern allows, at most 256 bytes.
pub fn valid_python_version(version: &str) -> bool {
    fn matches(bytes: &[u8], at: usize, parts: &[VersionPart]) -> bool {
        match parts.split_first() {
            None => at == bytes.len(),
            Some((part, rest)) => part(bytes, at)
                .into_iter()
                .any(|end| matches(bytes, end, rest)),
        }
    }
    version.len() <= MAX_PYTHON_VALUE_BYTES
        && version.is_ascii()
        && matches(version.to_ascii_lowercase().as_bytes(), 0, &VERSION_PARTS)
}

/// `key` of the root `pyproject.toml` as Pyrefly infers it: `[project]`'s, else
/// `[tool.poetry]`'s when `[project]` has no such key, with the section it came from. Where
/// Pyrefly silently drops a value that is not a string, this refuses it.
fn pyproject_value(
    manifest: &toml::Table,
    key: &str,
    valid: fn(&str) -> bool,
    what: &str,
) -> Result<Option<(String, &'static str)>> {
    for (label, path) in [
        ("[project]", &["project"][..]),
        ("[tool.poetry]", &["tool", "poetry"][..]),
    ] {
        let mut section = Some(manifest);
        for part in path {
            section = match section {
                Some(parent) => table(parent, part, PYPROJECT)?,
                None => None,
            };
        }
        match section.and_then(|section| section.get(key)) {
            None => {}
            Some(toml::Value::String(value)) if valid(value) => {
                return Ok(Some((value.clone(), label)));
            }
            Some(toml::Value::String(value)) => {
                return Err(unresolved(format!(
                    "{PYPROJECT}: {label} {key} {:?} is not {what}",
                    value.chars().take(64).collect::<String>()
                )));
            }
            Some(_) => {
                return Err(unresolved(format!(
                    "{PYPROJECT}: {label} {key} is not a string"
                )));
            }
        }
    }
    Ok(None)
}

/// The `[metadata]` keys of a `setup.cfg` as setuptools' `configparser` reads them: `=` or `:`
/// delimits a key, keys are lower-cased, full-line `#` and `;` comments are skipped, and a
/// line indented deeper than its key continues the value. A line that is neither, a key
/// before any section, and (as `configparser`'s strict mode refuses them) a repeated section
/// or `[metadata]` key are the typed refusal.
fn setup_cfg_metadata(input: &RootInput) -> Result<BTreeMap<String, String>> {
    if input.bytes == crate::skipped_config::PLACEHOLDER {
        return Err(unresolved(format!(
            "{SETUP_CFG} is over the config input cap and was not read"
        )));
    }
    let text = std::str::from_utf8(&input.bytes)
        .map_err(|_| unresolved(format!("{SETUP_CFG} is not UTF-8")))?;
    let mut sections = BTreeSet::new();
    let mut section: Option<&str> = None;
    let mut metadata: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    // The key a deeper-indented line continues, with its line's indent: a `[metadata]` key
    // (`Some`), or a key of another section, whose value is skipped (`None`).
    let mut open: Option<(Option<String>, usize)> = None;
    for (number, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        if trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.is_empty() {
            if let Some((Some(key), _)) = &open {
                metadata.entry(key.clone()).or_default().push("");
            }
            continue;
        }
        if let Some((key, key_indent)) = &open
            && indent > *key_indent
        {
            if let Some(key) = key {
                metadata.entry(key.clone()).or_default().push(trimmed);
            }
            continue;
        }
        open = None;
        if let Some(name) = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            if !sections.insert(name) {
                return Err(unresolved(format!(
                    "{SETUP_CFG}: [{}] appears twice",
                    name.chars().take(64).collect::<String>()
                )));
            }
            section = Some(name);
            continue;
        }
        let Some(at) = trimmed.find(['=', ':']) else {
            return Err(unresolved(format!(
                "{SETUP_CFG}: line {} is not a section, key or comment",
                number + 1
            )));
        };
        let key = trimmed[..at].trim().to_lowercase();
        let Some(section) = section else {
            return Err(unresolved(format!(
                "{SETUP_CFG}: line {} is a key before any section",
                number + 1
            )));
        };
        if key.is_empty() {
            return Err(unresolved(format!(
                "{SETUP_CFG}: line {} has an empty key",
                number + 1
            )));
        }
        if section != "metadata" {
            open = Some((None, indent));
            continue;
        }
        if metadata.contains_key(&key) {
            return Err(unresolved(format!(
                "{SETUP_CFG}: [metadata] {} appears twice",
                key.chars().take(64).collect::<String>()
            )));
        }
        metadata.insert(key.clone(), vec![trimmed[at + 1..].trim()]);
        open = Some((Some(key), indent));
    }
    Ok(metadata
        .into_iter()
        .map(|(key, lines)| (key, lines.join("\n").trim().to_owned()))
        .collect())
}

/// `key` of `setup.cfg`'s `[metadata]`, when it is a literal value. A setuptools `attr:` or
/// `file:` directive is not evaluated, so it sets nothing; a literal that is not `what` is the
/// typed refusal.
fn setup_cfg_value(
    metadata: &BTreeMap<String, String>,
    key: &str,
    valid: fn(&str) -> bool,
    what: &str,
) -> Result<Option<String>> {
    match metadata.get(key) {
        None => Ok(None),
        Some(value) if value.starts_with("attr:") || value.starts_with("file:") => Ok(None),
        Some(value) if valid(value) => Ok(Some(value.clone())),
        Some(value) => Err(unresolved(format!(
            "{SETUP_CFG}: [metadata] {key} {:?} is not {what}",
            value.chars().take(64).collect::<String>()
        ))),
    }
}

/// One Pyrefly SCIP setting read from `pyproject.toml`, else `setup.cfg`.
struct PythonKey<'a> {
    key: &'static str,
    flag: &'static str,
    name: &'static str,
    overridden: Option<&'a String>,
    default: &'static str,
    valid: fn(&str) -> bool,
    what: &'static str,
}

/// Pyrefly's SCIP settings: `python.projectName` and `python.projectVersion`, passed as
/// `--report-scip-project-name` and `--report-scip-project-version`, from the root
/// `pyproject.toml` as Pyrefly reads it, else the root `setup.cfg` `[metadata]` (#717, #1506).
/// Only the trusted worktree holds `pyproject.toml`; the restricted profile omits it, so there
/// neither file is read and the defaults apply unless overridden.
pub fn python(
    rules: &mut Rules,
    inputs: &RetainedInputs,
    trust: TrustProfile,
    overrides: &Overrides,
) -> Result<Vec<Setting>> {
    let pyproject = inputs.config.iter().find(|input| input.path == PYPROJECT);
    let needed =
        overrides.python_project_name.is_none() || overrides.python_project_version.is_none();
    let manifest = match pyproject {
        Some(input) if needed && trust == TrustProfile::Trusted => {
            Some((input, parse_toml(input)?))
        }
        _ => None,
    };
    let setup_cfg = inputs.config.iter().find(|input| input.path == SETUP_CFG);
    let mut metadata: Option<BTreeMap<String, String>> = None;
    let keys = [
        PythonKey {
            key: "name",
            flag: PYTHON_PROJECT_NAME_FLAG,
            name: "python.projectName",
            overridden: overrides.python_project_name.as_ref(),
            default: PYTHON_PROJECT_NAME,
            valid: valid_python_name,
            what: "a Python project name",
        },
        PythonKey {
            key: "version",
            flag: PYTHON_PROJECT_VERSION_FLAG,
            name: "python.projectVersion",
            overridden: overrides.python_project_version.as_ref(),
            default: PYTHON_PROJECT_VERSION,
            valid: valid_python_version,
            what: "a PEP 440 version",
        },
    ];
    let mut settings = Vec::new();
    for PythonKey {
        key,
        flag,
        name,
        overridden,
        default,
        valid,
        what,
    } in keys
    {
        let mut derived = match (overridden, &manifest) {
            (None, Some((input, manifest))) => {
                pyproject_value(manifest, key, valid, what)?.map(|(value, section)| {
                    (value, format!("{section} {key} of pyproject.toml"), *input)
                })
            }
            _ => None,
        };
        if let (None, None, Some(input), TrustProfile::Trusted) =
            (overridden, &derived, setup_cfg, trust)
        {
            if metadata.is_none() {
                metadata = Some(setup_cfg_metadata(input)?);
            }
            derived = setup_cfg_value(
                metadata.as_ref().unwrap_or(&BTreeMap::new()),
                key,
                valid,
                what,
            )?
            .map(|value| (value, format!("[metadata] {key} of setup.cfg"), input));
        }
        let fallback = || match (trust, pyproject, setup_cfg) {
            (TrustProfile::Restricted, Some(_), _) | (TrustProfile::Restricted, _, Some(_)) => {
                "the restricted profile omits pyproject.toml and reads neither it nor setup.cfg"
                    .to_owned()
            }
            (_, None, None) => "no root pyproject.toml or setup.cfg".to_owned(),
            (_, Some(_), None) => {
                format!("pyproject.toml sets no [project] or [tool.poetry] {key}")
            }
            (_, None, Some(_)) => {
                format!("setup.cfg sets no literal [metadata] {key}")
            }
            (_, Some(_), Some(_)) => format!(
                "pyproject.toml sets no [project] or [tool.poetry] {key}, and setup.cfg no literal [metadata] {key}"
            ),
        };
        let setting = match (overridden, derived) {
            (Some(value), _) => Setting {
                name,
                value: json!(value),
                source: Source::Override,
                from: Vec::new(),
                detail: format!("given with --python-project-{key}; it replaces the derived {key}"),
            },
            (None, Some((value, detail, input))) => Setting {
                name,
                value: json!(value),
                source: Source::Project,
                from: vec![Origin::of(input)],
                detail,
            },
            (None, None) => Setting {
                name,
                value: json!(default),
                source: Source::Default,
                from: Vec::new(),
                detail: fallback(),
            },
        };
        let value = setting.value.as_str().unwrap_or(default).to_owned();
        rules.args.push((flag, value));
        settings.push(setting);
    }
    Ok(settings)
}

/// The module path of a Python source below its module root (`roots` longest first), as
/// components: the extension and a trailing `__init__` dropped (#1506). `None` for a source
/// that is not a `.py` or `.pyi` file, or that names its root itself.
fn python_module_parts<'p>(roots: &[String], path: &'p str) -> Option<Vec<&'p str>> {
    let relative = match crate::scip_raw::python_root(roots, path) {
        "" => path,
        root => &path[root.len() + 1..],
    };
    let stem = relative
        .strip_suffix(".py")
        .or_else(|| relative.strip_suffix(".pyi"))?;
    let mut parts: Vec<&str> = stem.split('/').collect();
    if parts.last() == Some(&"__init__") {
        parts.pop();
    }
    (!parts.is_empty()).then_some(parts)
}

/// Pyrefly's module roots and module names for the requested Python `paths` (#1506).
///
/// - **Roots.** The source roots the retained root `pyproject.toml` declares, as admission reads
///   them, that hold a requested source, longest first; then `src` when a source is an
///   importable package or module directly under a top-level `src/` and no declared root holds
///   it (a conventional src layout, the root pyright adds by default); then the checkout root.
///   They are passed as `--search-path`, with Pyrefly's own search-path heuristics off, so
///   Pyrefly names each source by its path below its root, as admission requires.
/// - **Unimportable sources.** Pyrefly names a source no import can name `__unknown__`, shared
///   by every such document, and its marker names no document. A source with a module path
///   component that is not an identifier (and no `.` inside one) gets its dotted module path
///   instead, the name admission expects; no importable module can have it.
/// - **Ambiguous sources.** Two sources whose module paths meet (`pkg/foo.bar.py` and
///   `pkg/foo/bar.py`, `a/b.c-d.py` and `a/b/c-d.py`, a source under a root and one at the top
///   with the same path below it) would name one module. When exactly one of them (with its
///   `.pyi` stub) is importable, every other gets its path-bound identity
///   ([`crate::scip_raw::ambiguous_module_name`]), which holds a `/` no path-derived name can;
///   otherwise all of them do. Admission binds that name to that document
///   alone, so the document is admitted under an identity nothing else has, and nothing
///   aliases. (Excluding it instead would leave a source with no claims, and the import then
///   asserts no external target in the language at all.)
///
/// The names go in a generated `--module-names` file keyed by worktree path; with none, nothing
/// is written.
pub fn pyrefly_module_names(
    rules: &mut Rules,
    paths: &[String],
    inputs: &RetainedInputs,
) -> Result<()> {
    let declared = inputs
        .config
        .iter()
        .find(|input| input.path == PYPROJECT)
        .map(|input| crate::scip_raw::python_source_roots(&input.bytes))
        .unwrap_or_default();
    let roots = crate::scip_raw::longest_first(declared.into_iter().filter(|root| {
        paths.iter().any(|path| {
            path.strip_prefix(root.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        })
    }));
    for root in &roots {
        rules.args.push((PYREFLY_SEARCH_PATH, root.clone()));
    }
    // A conventional src layout (#1506): `src` after the declared roots, before the checkout.
    let src = !roots.iter().any(|root| root == "src")
        && paths
            .iter()
            .any(|path| crate::scip_raw::python_root(&roots, path) == "src");
    if src {
        rules.args.push((PYREFLY_SEARCH_PATH, "src".into()));
    }
    rules.args.push((PYREFLY_SEARCH_PATH, ".".into()));
    // Each module path, with the sources (by stem, so a `.py` and its `.pyi` are one) that have it.
    let mut modules: BTreeMap<String, BTreeMap<&str, Vec<&str>>> = BTreeMap::new();
    for path in paths {
        let Some(parts) = python_module_parts(&roots, path) else {
            continue;
        };
        let stem = path
            .strip_suffix(".pyi")
            .or_else(|| path.strip_suffix(".py"))
            .unwrap_or(path);
        modules
            .entry(parts.join("."))
            .or_default()
            .entry(stem)
            .or_default()
            .push(path);
    }
    let mut names: BTreeMap<&str, String> = BTreeMap::new();
    // A source below `src` that the rule roots at the checkout: Pyrefly would name it from `src`.
    let below_src = |path: &str| {
        src && path.starts_with("src/") && crate::scip_raw::python_root(&roots, path).is_empty()
    };
    for (module, stems) in &modules {
        let importable = |paths: &Vec<&str>| {
            python_module_parts(&roots, paths[0])
                .is_some_and(|parts| parts.iter().all(|part| identifier(part)))
        };
        if stems.len() > 1 {
            let kept: Vec<&&str> = stems
                .iter()
                .filter(|(_, paths)| importable(paths))
                .map(|(stem, _)| stem)
                .collect();
            for (stem, paths) in stems {
                for path in paths {
                    if kept.len() != 1 || kept[0] != stem {
                        names.insert(path, crate::scip_raw::ambiguous_module_name(path));
                    } else if below_src(path) {
                        // The importable one keeps its name, from the checkout.
                        names.insert(path, module.clone());
                    }
                }
            }
            continue;
        }
        let Some((_, paths)) = stems.iter().next() else {
            continue;
        };
        let parts = python_module_parts(&roots, paths[0]).unwrap_or_default();
        let plain = parts
            .iter()
            .all(|part| part.is_ascii() && !part.contains('.'));
        // Pyrefly names a source below `src` from that root, so one the rule roots at the
        // checkout (`src/__init__.py`, `src/my-tool/x.py`, `src/foo.bar.py`) always gets an
        // override: its checkout-relative name, or, when a component holds a `.`, its
        // path-bound identity, since that dotted name could be another module's.
        let below = below_src(paths[0]);
        for path in paths {
            if below && !plain {
                names.insert(path, crate::scip_raw::ambiguous_module_name(path));
            } else if plain && (below || !parts.iter().all(|part| identifier(part))) {
                names.insert(path, module.clone());
            }
        }
    }
    if !names.is_empty() {
        rules.generated.push(Generated {
            path: PYREFLY_MODULE_NAMES.into(),
            bytes: serde_json::to_vec(&names)?,
            default_only: false,
            executable: false,
        });
    }
    Ok(())
}

/// scip-java's `java.buildTool`. The trusted profile passes it as `--build-tool`; the
/// restricted profile omits the build files, so scip-java reads the Trellis-written
/// `lsif-java.json` and nothing is passed. A trusted Gradle or Maven run also lists
/// `java.buildLauncher` and supplies the checkout's wrapper (#1510), and a trusted Gradle run
/// lists `java.toolchain`.
pub fn java(
    rules: &mut Rules,
    inputs: &RetainedInputs,
    trust: TrustProfile,
    overridden: Option<JavaBuildTool>,
    workspace: &Path,
) -> Result<Vec<Setting>> {
    let mut settings = vec![java_build_tool(
        rules, inputs, trust, overridden, workspace,
    )?];
    let tool = match settings[0].value.as_str() {
        Some("Gradle") => JavaBuildTool::Gradle,
        Some("Maven") => JavaBuildTool::Maven,
        _ => return Ok(settings),
    };
    if tool == JavaBuildTool::Gradle {
        settings.push(java_toolchain(inputs)?);
    }
    settings.push(build_launcher(rules, tool, workspace)?);
    settings.push(build_inputs(rules, tool, workspace)?);
    Ok(settings)
}

/// The setting that names a trusted Gradle run's JDK feature release (#1510).
pub const JAVA_TOOLCHAIN: &str = "java.toolchain";
/// The setting that names what runs a trusted Gradle or Maven build (#1510).
pub const JAVA_BUILD_LAUNCHER: &str = "java.buildLauncher";
/// The setting that counts the build inputs a trusted Gradle or Maven run is supplied (#1510).
pub const JAVA_BUILD_INPUTS: &str = "java.buildInputs";

/// `java.toolchain`: the feature release `JavaLanguageVersion.of(N)` names in the root
/// `build.gradle` or `build.gradle.kts`, read as text (Gradle build files are code, and are
/// never run to find it). More than one release there is contradictory.
fn java_toolchain(inputs: &RetainedInputs) -> Result<Setting> {
    let name = JAVA_TOOLCHAIN;
    let mut found: BTreeSet<u32> = BTreeSet::new();
    let mut from = Vec::new();
    for input in inputs
        .config
        .iter()
        .filter(|input| matches!(input.path.as_str(), "build.gradle" | "build.gradle.kts"))
    {
        let releases = toolchain_releases(
            &String::from_utf8_lossy(&input.bytes),
            input.path.ends_with(".kts"),
        );
        if !releases.is_empty() {
            from.push(Origin::of(input));
            found.extend(releases);
        }
    }
    match found.len() {
        0 => Ok(Setting {
            name,
            value: Value::Null,
            source: Source::Default,
            from: Vec::new(),
            detail: "the root Gradle build file declares no toolchain, so the configured JAVA_HOME, else the first JDK on the declared PATH, runs the build".into(),
        }),
        1 => {
            let release = *found.first().expect("one release");
            Ok(Setting {
                name,
                value: json!(release),
                source: Source::Project,
                detail: format!(
                    "JavaLanguageVersion.of({release}) selects the JDK {release} at JAVA_HOME or on the declared PATH"
                ),
                from,
            })
        }
        _ => Err(unresolved(format!(
            "the root Gradle build file declares toolchains {}, and Trellis will not choose",
            found
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(" and ")
        ))),
    }
}

/// The releases `JavaLanguageVersion.of(<N>)` or `JavaLanguageVersion.of("<N>")` name in the
/// code of `text`, a Groovy or (`kotlin`) Kotlin build script. A call inside a comment or a
/// string does not count, and a script the pass is uncertain about gives none
/// ([`super::gradle_text::mask`]).
pub fn toolchain_releases(text: &str, kotlin: bool) -> BTreeSet<u32> {
    const CALL: &str = "JavaLanguageVersion.of(";
    let masked = super::gradle_text::mask(text, kotlin);
    let mut out = BTreeSet::new();
    // A possible slashy string makes the code uncertain, so no toolchain is inferred and the
    // configured JAVA_HOME or the PATH's JDK runs the build.
    if masked.uncertain {
        return out;
    }
    for (at, _) in masked.code.match_indices(CALL) {
        let argument = masked.code_and_strings[at + CALL.len()..].trim_start();
        let argument = argument.strip_prefix(['"', '\'']).unwrap_or(argument);
        let digits: String = argument.chars().take_while(char::is_ascii_digit).collect();
        let after = argument[digits.len()..]
            .trim_start_matches(['"', '\''])
            .trim_start();
        if after.starts_with(')')
            && let Ok(release) = digits.parse::<u32>()
            && digits.len() <= 4
        {
            out.insert(release);
        }
    }
    out
}

/// The largest wrapper or build input file supplied from the checkout.
pub const MAX_WRAPPER_BYTES: u64 = 4 * 1024 * 1024;
/// The most build files (`build.gradle(.kts)`, `settings.gradle(.kts)`, `gradle.properties`
/// or `pom.xml`) supplied from the checkout.
pub const MAX_BUILD_FILES: usize = 512;
/// The most files supplied from each of `buildSrc/`, `gradle/` and `.mvn/`.
pub const MAX_BUILD_TREE_FILES: usize = 2048;
/// The most bytes of build inputs one plan supplies.
pub const MAX_BUILD_INPUT_BYTES: u64 = 64 * 1024 * 1024;
/// The most directory entries the searches for build inputs look at, all together.
pub const MAX_BUILD_WALK_ENTRIES: usize = 500_000;
/// Directories the search for build files does not enter: VCS and tool state, dependencies and
/// build output. Other hidden directories are skipped too.
const SKIPPED_BUILD_DIRS: [&str; 3] = ["node_modules", "build", "target"];

/// The bytes of the checkout's regular file `relative`, or `None` when it (or a directory on
/// the way) is absent. A symlink is followed only to a regular file inside the checkout; one
/// that leaves it, or anything else that is not a readable regular file within the cap,
/// refuses.
fn checkout_file(workspace: &Path, relative: &str) -> Result<Option<Vec<u8>>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let path = workspace.join(relative);
    for dir in Path::new(relative).ancestors().skip(1) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        match std::fs::symlink_metadata(workspace.join(dir)) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(unresolved(format!("{relative}: {error}"))),
        }
    }
    let path = match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let inside = std::fs::canonicalize(&path).ok().filter(|real| {
                std::fs::canonicalize(workspace).is_ok_and(|root| real.starts_with(root))
            });
            match inside {
                Some(real) => real,
                None => {
                    return Err(unresolved(format!(
                        "{relative} is a symlink that leaves the checkout"
                    )));
                }
            }
        }
        Ok(_) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unresolved(format!("{relative}: {error}"))),
    };
    // Non-blocking, so a named pipe cannot stall the plan before the regular-file check.
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unresolved(format!("{relative}: {error}"))),
    };
    let meta = file
        .metadata()
        .map_err(|error| unresolved(format!("{relative}: {error}")))?;
    ensure!(
        meta.is_file(),
        unresolved(format!("{relative} is not a regular file"))
    );
    let mut bytes = Vec::new();
    file.take(MAX_WRAPPER_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| unresolved(format!("{relative}: {error}")))?;
    ensure!(
        bytes.len() as u64 <= MAX_WRAPPER_BYTES,
        unresolved(format!(
            "{relative} is larger than {MAX_WRAPPER_BYTES} bytes"
        ))
    );
    Ok(Some(bytes))
}

/// Every file of the checkout named one of `names`, as relative paths, found without
/// following a symlinked directory and without entering hidden directories or
/// `SKIPPED_BUILD_DIRS`. More than `MAX_BUILD_FILES` matches, or more than
/// `MAX_BUILD_WALK_ENTRIES` entries looked at, refuses.
fn find_build_files(workspace: &Path, names: &[&str], budget: &mut usize) -> Result<Vec<String>> {
    let mut found = Vec::new();
    let mut pending = vec![String::new()];
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(workspace.join(&dir))
            .map_err(|error| unresolved(format!("{}: {error}", display_dir(&dir))))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| unresolved(format!("{}: {error}", display_dir(&dir))))?;
            charge(budget)?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let relative = if dir.is_empty() {
                name.clone()
            } else {
                format!("{dir}/{name}")
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !name.starts_with('.') && !SKIPPED_BUILD_DIRS.contains(&name.as_str()) {
                    pending.push(relative);
                }
            } else if names.contains(&name.as_str()) {
                found.push(relative);
                ensure!(
                    found.len() <= MAX_BUILD_FILES,
                    unresolved(format!(
                        "the checkout has more than {MAX_BUILD_FILES} {} files",
                        names.join(" or ")
                    ))
                );
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Charge one directory entry against the searches' shared budget (#1510).
fn charge(budget: &mut usize) -> Result<()> {
    ensure!(
        *budget > 0,
        unresolved(format!(
            "the checkout has more than {MAX_BUILD_WALK_ENTRIES} entries to search for build inputs"
        ))
    );
    *budget -= 1;
    Ok(())
}

fn display_dir(dir: &str) -> &str {
    if dir.is_empty() { "the checkout" } else { dir }
}

/// Every file under the checkout's directory `root` (`buildSrc`, `gradle` or `.mvn`), as relative paths,
/// without following a symlinked directory and without entering `skip` below it. An absent
/// directory has none; more than `MAX_BUILD_TREE_FILES` refuses.
fn tree_files(
    workspace: &Path,
    root: &str,
    skip: &[&str],
    budget: &mut usize,
) -> Result<Vec<String>> {
    match std::fs::symlink_metadata(workspace.join(root)) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok(Vec::new()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(unresolved(format!("{root}: {error}"))),
    }
    let mut found = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(workspace.join(&dir))
            .map_err(|error| unresolved(format!("{dir}: {error}")))?;
        for entry in entries {
            let entry = entry.map_err(|error| unresolved(format!("{dir}: {error}")))?;
            charge(budget)?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                return Err(unresolved(format!(
                    "{dir} holds a file name that is not UTF-8"
                )));
            };
            let relative = format!("{dir}/{name}");
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !skip.contains(&relative.as_str()) {
                    pending.push(relative);
                }
            } else {
                found.push(relative);
                ensure!(
                    found.len() <= MAX_BUILD_TREE_FILES,
                    unresolved(format!(
                        "{root} holds more than {MAX_BUILD_TREE_FILES} files"
                    ))
                );
            }
        }
    }
    found.sort();
    Ok(found)
}

/// `java.buildInputs` (#1510): the build's own inputs, which the retained revision does not
/// hold, supplied into the worktree and listed under `generatedConfig` with their hashes.
/// Gradle: every `build.gradle(.kts)`, `settings.gradle(.kts)` and `gradle.properties`, the
/// root `gradle/**` (version catalogs and script plugins), and `buildSrc/**` (but its `build/`
/// and `.gradle/`). Maven:
/// every `pom.xml` and `.mvn/**`. A file the retained revision holds at the same path keeps its
/// retained bytes. Over `MAX_BUILD_FILES`, `MAX_BUILD_TREE_FILES` or `MAX_BUILD_INPUT_BYTES`
/// refuses.
fn build_inputs(rules: &mut Rules, tool: JavaBuildTool, workspace: &Path) -> Result<Setting> {
    build_inputs_within(rules, tool, workspace, MAX_BUILD_WALK_ENTRIES)
}

/// [`build_inputs`] with `budget` directory entries for every search together.
pub(crate) fn build_inputs_within(
    rules: &mut Rules,
    tool: JavaBuildTool,
    workspace: &Path,
    mut budget: usize,
) -> Result<Setting> {
    let budget = &mut budget;
    let paths: Vec<String> = match tool {
        JavaBuildTool::Gradle => {
            let mut paths = find_build_files(
                workspace,
                &[
                    "build.gradle",
                    "build.gradle.kts",
                    "settings.gradle",
                    "settings.gradle.kts",
                    "gradle.properties",
                ],
                budget,
            )?;
            // Version catalogs, script plugins a build applies with `apply from`, and the
            // daemon JVM criteria all live under the root `gradle/`.
            paths.extend(tree_files(workspace, "gradle", &[], budget)?);
            paths.extend(tree_files(
                workspace,
                "buildSrc",
                &["buildSrc/build", "buildSrc/.gradle"],
                budget,
            )?);
            paths
        }
        _ => {
            let mut paths = find_build_files(workspace, &["pom.xml"], budget)?;
            paths.extend(tree_files(workspace, ".mvn", &[], budget)?);
            paths
        }
    };
    let mut supplied: BTreeSet<String> = rules
        .generated
        .iter()
        .filter_map(|file| file.path.strip_prefix("worktree/").map(str::to_owned))
        .collect();
    let (mut files, mut bytes_total) = (0_u64, 0_u64);
    for path in paths {
        if !supplied.insert(path.clone()) {
            continue;
        }
        let Some(bytes) = checkout_file(workspace, &path)? else {
            continue;
        };
        bytes_total += bytes.len() as u64;
        ensure!(
            bytes_total <= MAX_BUILD_INPUT_BYTES,
            unresolved(format!(
                "the build inputs are larger than {MAX_BUILD_INPUT_BYTES} bytes"
            ))
        );
        files += 1;
        rules.generated.push(Generated {
            path: format!("worktree/{path}"),
            bytes,
            default_only: true,
            executable: false,
        });
    }
    Ok(Setting {
        name: JAVA_BUILD_INPUTS,
        value: json!({"files": files, "bytes": bytes_total}),
        source: Source::Project,
        from: Vec::new(),
        detail: match tool {
            JavaBuildTool::Gradle => "every build.gradle(.kts), settings.gradle(.kts) and gradle.properties, the root gradle/** and buildSrc/**, listed under generatedConfig".into(),
            _ => "every pom.xml and .mvn/**, listed under generatedConfig".into(),
        },
    })
}

/// `java.buildLauncher` (#1510): the checkout's wrapper when it has one, supplied into the
/// worktree and listed under `generatedConfig`; else `gradle` or `mvn`, which the plan resolves
/// on the declared PATH. Gradle's wrapper is `gradlew` with `gradle/wrapper/gradle-wrapper.jar`
/// and `gradle-wrapper.properties`; Maven's is `mvnw` with
/// `.mvn/wrapper/maven-wrapper.properties` (the rest of `.mvn/` comes with the build inputs).
fn build_launcher(rules: &mut Rules, tool: JavaBuildTool, workspace: &Path) -> Result<Setting> {
    let name = JAVA_BUILD_LAUNCHER;
    let (script, required, program): (&str, Vec<String>, &str) = match tool {
        JavaBuildTool::Gradle => (
            "gradlew",
            vec![
                "gradle/wrapper/gradle-wrapper.jar".into(),
                "gradle/wrapper/gradle-wrapper.properties".into(),
            ],
            "gradle",
        ),
        _ => (
            "mvnw",
            vec![".mvn/wrapper/maven-wrapper.properties".into()],
            "mvn",
        ),
    };
    let mut files = Vec::new();
    for path in std::iter::once(script.to_owned()).chain(required) {
        match checkout_file(workspace, &path)? {
            Some(bytes) => files.push((path, bytes)),
            None => {
                return Ok(Setting {
                    name,
                    value: json!(program),
                    source: Source::Default,
                    from: Vec::new(),
                    detail: format!(
                        "the checkout has no complete {script} wrapper ({path} is absent), so the {program} on the declared PATH runs the build"
                    ),
                });
            }
        }
    }
    let from = files
        .iter()
        .map(|(path, bytes)| Origin {
            path: path.clone(),
            sha256: hex::encode(sha2::Sha256::digest(bytes)),
        })
        .collect();
    for (path, bytes) in files {
        rules.generated.push(Generated {
            executable: path == script,
            path: format!("worktree/{path}"),
            bytes,
            default_only: true,
        });
    }
    Ok(Setting {
        name,
        value: json!(script),
        source: Source::Project,
        from,
        detail: format!("the checkout's {script} wrapper runs the build"),
    })
}

/// scip-java's `java.buildTool`.
fn java_build_tool(
    rules: &mut Rules,
    inputs: &RetainedInputs,
    trust: TrustProfile,
    overridden: Option<JavaBuildTool>,
    workspace: &Path,
) -> Result<Setting> {
    let name = "java.buildTool";
    if trust == TrustProfile::Restricted {
        return Ok(Setting {
            name,
            value: json!("SCIP"),
            source: Source::Default,
            from: Vec::new(),
            detail: "the restricted profile omits the build files, so scip-java reads the Trellis-written lsif-java.json".into(),
        });
    }
    // scip-java 0.14 also detects Gradle by a root `gradlew`, which the retained revision does
    // not hold, so the checkout's is read (#1510).
    let gradlew = match checkout_file(workspace, "gradlew")? {
        Some(bytes) => vec![Origin {
            path: "gradlew".into(),
            sha256: hex::encode(sha2::Sha256::digest(&bytes)),
        }],
        None => Vec::new(),
    };
    let present = |tool: JavaBuildTool| -> Vec<Origin> {
        let retained = inputs
            .config
            .iter()
            .filter(|input| tool.files().contains(&input.path.as_str()))
            .map(Origin::of);
        match tool {
            JavaBuildTool::Gradle => retained.chain(gradlew.iter().cloned()).collect(),
            _ => retained.collect(),
        }
    };
    let detected: Vec<(JavaBuildTool, Vec<Origin>)> = [
        JavaBuildTool::Scip,
        JavaBuildTool::Maven,
        JavaBuildTool::Gradle,
    ]
    .into_iter()
    .map(|tool| (tool, present(tool)))
    .filter(|(_, files)| !files.is_empty())
    .collect();
    let paths = |files: &[Origin]| {
        files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let setting = match (overridden, detected.as_slice()) {
        (Some(tool), _) => {
            if present(tool).is_empty() {
                return Err(unresolved(format!(
                    "--java-build-tool {}, but the checkout has no root {}{}",
                    tool.as_str().to_ascii_lowercase(),
                    tool.files().join(" or "),
                    if tool == JavaBuildTool::Gradle {
                        " or gradlew"
                    } else {
                        ""
                    }
                )));
            }
            Setting {
                name,
                value: json!(tool.as_str()),
                source: Source::Override,
                from: Vec::new(),
                detail: "given with --java-build-tool; it replaces the detected build tool".into(),
            }
        }
        (None, []) => {
            return Ok(Setting {
                name,
                value: Value::Null,
                source: Source::Default,
                from: Vec::new(),
                detail: "no root pom.xml, build.gradle, build.gradle.kts, settings.gradle, gradlew or lsif-java.json, so scip-java detects no build tool".into(),
            });
        }
        (None, [(tool, files)]) => Setting {
            name,
            value: json!(tool.as_str()),
            source: Source::Project,
            from: files.clone(),
            detail: format!("{} selects {}", paths(files), tool.as_str()),
        },
        (None, detected) => {
            let all: Vec<Origin> = detected
                .iter()
                .flat_map(|(_, files)| files.iter().cloned())
                .collect();
            let tools: Vec<&str> = detected.iter().map(|(tool, _)| tool.as_str()).collect();
            return Err(unresolved(format!(
                "{} select {}, and scip-java will not choose; pass --java-build-tool {}",
                paths(&all),
                tools.join(" and "),
                detected
                    .iter()
                    .map(|(tool, _)| tool.as_str().to_ascii_lowercase())
                    .collect::<Vec<_>>()
                    .join(" or ")
            )));
        }
    };
    if let Some(tool) = setting.value.as_str() {
        rules.args.push(("--build-tool", tool.to_owned()));
    }
    Ok(setting)
}
