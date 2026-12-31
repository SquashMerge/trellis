//! The plan/driver contract for TypeScript workspace package projects (#1873).
//! Table and report validation belongs to their consumers. V1 stays frozen;
//! workspace links (#1978) have separate v2 wire shapes.
//! Preparation freezes package-only inputs without changing the authored worktree rules.

use super::profiles::{Generated, Rules};
use super::settings::Setting;
use super::tsconfig::{self, PackageConfigError};
use super::worktree::{RetainedInputs, RootInput};
use crate::capture_records::is_project_config_name;
use crate::js_workspace_inventory::{self as inventory, Declaration, Manifest};
use crate::references::work::{REFERENCE_CEILING, Work};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(crate) const MAX_REPORTED_SKIPS: usize = 20;
pub(crate) const MAX_SKIP_DETAIL_CHARS: usize = 200;
pub(crate) const MAX_CANDIDATES: usize = 256;
pub(crate) const MAX_CONFIGS: usize = 256;
pub(crate) const MAX_OVERLAY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Table {
    pub version: u32,
    pub producer: String,
    pub members: Vec<String>,
    pub candidates: Vec<String>,
    pub configs: Vec<String>,
    pub replaces: Vec<String>,
    pub overlay: Vec<Overlay>,
    pub configs_left: u32,
    /// Whether Trellis's generated config makes one project of the whole checkout, so that the
    /// driver scopes `declare module` blocks to their packages (#2058). Absent otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub generated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Overlay {
    /// Source relative to the table's folder.
    pub from: String,
    /// Destination relative to the captured checkout.
    pub to: String,
    pub sha256: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AuthoredOutcome {
    Documents,
    Empty,
    Invalid,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SkipReason {
    Config,
    Reference,
    Preset,
    Identity,
    Limit,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Report {
    pub version: u32,
    pub authored: AuthoredOutcome,
    pub tried: u64,
    pub configs: u64,
    pub nothing_to_add: u64,
    pub ran: Vec<(String, u64)>,
    pub skipped: Vec<(String, SkipReason, String)>,
}

pub(crate) mod v2 {
    use super::{AuthoredOutcome, Overlay, SkipReason};
    use serde::{Deserialize, Serialize};
    use std::collections::BTreeMap;

    #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub(crate) struct Table {
        pub version: u32,
        pub producer: String,
        pub members: Vec<String>,
        pub candidates: Vec<String>,
        pub configs: Vec<String>,
        pub replaces: Vec<String>,
        pub overlay: Vec<Overlay>,
        pub configs_left: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pub generated: bool,
        #[serde(deserialize_with = "Option::deserialize")]
        pub links: Option<Links>,
    }

    #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub(crate) struct Links {
        pub typescript: String,
        pub declared: BTreeMap<String, BTreeMap<String, String>>,
        pub single: BTreeMap<String, String>,
        pub root_declared: BTreeMap<String, String>,
        pub root_fallback_denied: BTreeMap<String, Vec<String>>,
        pub mentions: BTreeMap<String, Vec<String>>,
        pub boundaries: Vec<String>,
        pub ignore: Vec<(String, Vec<String>)>,
        pub symlinks: Vec<String>,
        pub not_captured: Vec<String>,
    }

    #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub(crate) struct Report {
        pub version: u32,
        pub authored: AuthoredOutcome,
        pub tried: u64,
        pub configs: u64,
        pub nothing_to_add: u64,
        pub ran: Vec<(String, u64)>,
        pub skipped: Vec<(String, SkipReason, String)>,
        pub links: LinkReport,
    }

    #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub(crate) struct LinkReport {
        pub bound: u64,
        pub refused_totals: BTreeMap<RefusalReason, u64>,
        pub refused: Vec<(RefusalReason, String, String, u64)>,
        pub projects_without: u64,
        pub relied_on: Vec<(String, PathKind)>,
        pub without_links: Vec<String>,
        #[serde(deserialize_with = "Option::deserialize")]
        pub rejected: Option<Rejection>,
    }

    #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub(crate) enum RefusalReason {
        BaseUrl,
        Boundary,
        Ignored,
        ImportText,
        Imports,
        NotSingle,
        NotThroughMember,
        OtherPackageMiss,
        OutsideMember,
        Paths,
        PreserveSymlinks,
        Symlink,
        Uncaptured,
        Undeclared,
    }

    #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub(crate) enum PathKind {
        File,
        Folder,
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub(crate) enum Rejection {
        Identity,
        Limit,
    }
}

/// A package excluded during planning, or a bounded detail in the merged summary.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SkippedPackage {
    pub path: String,
    pub reason: SkipReason,
    pub detail: String,
}

/// Accepted overlay bytes, kept separately from the authored worktree until its phase ends.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FrozenOverlay {
    pub entry: Overlay,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Plan {
    /// Every member retains ownership, whether or not it can run.
    pub members: Vec<String>,
    /// The first 256 eligible paths, reserved before planning skips without backfill.
    pub slots: Vec<String>,
    pub candidates: Vec<String>,
    pub configs: Vec<String>,
    pub replaces: Vec<String>,
    /// Distinct attempted project configs, including failed reads.
    pub charged_configs: BTreeSet<String>,
    /// Charged configs of planning-skipped packages, deducted from the driver's allowance.
    pub skipped_configs: BTreeSet<String>,
    pub skipped: Vec<SkippedPackage>,
    pub overlay: Vec<FrozenOverlay>,
    pub reason: Option<String>,
}

pub(crate) struct Preparation<'a> {
    pub scripts: &'a [String],
    pub check: &'a mut dyn FnMut() -> Result<()>,
}

/// The bounded CLI/daemon run summary, separate from import coverage.
/// Consumers retain full reason totals but only the first [`MAX_REPORTED_SKIPS`] details,
/// in path order, with each detail at most [`MAX_SKIP_DETAIL_CHARS`] characters.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PackageProjectsSummary {
    pub tried: u64,
    pub configs: u64,
    pub nothing_to_add: u64,
    pub ran: Vec<(String, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authored: Option<AuthoredOutcome>,
    pub skip_totals: BTreeMap<SkipReason, u64>,
    pub skipped: Vec<SkippedPackage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_reason: Option<String>,
}

fn project_config(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "tsconfig.json" || is_project_config_name(name)
}

/// Captured paths contain no links. Longest directory prefix is therefore the nearest member;
/// an unreadable or skipped member is deliberately not removed from this inventory.
pub(crate) fn owner<'a>(members: &'a [String], path: &str) -> Option<&'a str> {
    members
        .iter()
        .filter(|member| {
            path == member.as_str()
                || path
                    .strip_prefix(member.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        })
        .max_by_key(|member| member.len())
        .map(String::as_str)
}

fn skipped(path: &str, reason: SkipReason, detail: impl AsRef<str>) -> SkippedPackage {
    SkippedPackage {
        path: path.to_owned(),
        reason,
        detail: detail
            .as_ref()
            .chars()
            .take(MAX_SKIP_DETAIL_CHARS)
            .collect(),
    }
}

/// Prepare only package inputs. The caller retains the authored rules unchanged and stages
/// these frozen additions separately for installation after the authored phase.
#[cfg(test)]
pub(crate) fn prepare(
    inputs: &RetainedInputs,
    authored_rules: &Rules,
    project: &Setting,
    references: &Setting,
    workspace: &Path,
    producer_version: &str,
    preparation: &mut Preparation<'_>,
) -> Result<Plan> {
    let members = membership(inputs, preparation.check)?;
    prepare_with_members(
        inputs,
        authored_rules,
        project,
        references,
        workspace,
        producer_version,
        preparation,
        members,
    )
}

/// The common, version-independent ownership inventory. Link settings do not prepare overlays
/// or depend on the producer's requested languages.
pub(crate) fn membership(
    inputs: &RetainedInputs,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Plan> {
    let mut plan = Plan::default();
    let manifests: Vec<_> = inputs
        .config
        .iter()
        .chain(&inputs.dependencies)
        .map(|file| Manifest {
            path: &file.path,
            bytes: Some(&file.bytes),
        })
        .collect();
    let mut work = Work::new(REFERENCE_CEILING);
    let mut inventory = match inventory::members(&manifests, &mut work, &mut || check()) {
        Ok(None) => return Ok(plan),
        Ok(Some(Declaration::Members(inventory))) => inventory,
        Err(error) if !error.to_string().starts_with("bounded_work:") => return Err(error),
        Ok(Some(Declaration::Unreadable)) | Err(_) => {
            plan.reason = Some("workspace declaration cannot be read".into());
            return Ok(plan);
        }
    };
    let mut members = BTreeSet::new();
    loop {
        match inventory.next(&mut work, &mut || check()) {
            Ok(Some(member)) => {
                members.insert(member.dir.to_owned());
            }
            Ok(None) => break,
            Err(error) if !error.to_string().starts_with("bounded_work:") => return Err(error),
            Err(_) => {
                plan.reason =
                    Some("workspace declaration cannot be read within its work bound".into());
                return Ok(plan);
            }
        }
    }
    plan.members = members.into_iter().collect();
    Ok(plan)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_with_members(
    inputs: &RetainedInputs,
    authored_rules: &Rules,
    project: &Setting,
    references: &Setting,
    workspace: &Path,
    producer_version: &str,
    preparation: &mut Preparation<'_>,
    mut plan: Plan,
) -> Result<Plan> {
    (preparation.check)()?;
    let selected = project
        .value
        .as_str()
        .filter(|value| matches!(*value, "tsconfig.json" | "jsconfig.json"));
    if project.name != "typescript.project"
        || !selected.is_some_and(|path| inputs.config.iter().any(|file| file.path == path))
    {
        return Ok(Plan::default());
    }
    if producer_version != "0.4.0" {
        plan = Plan::default();
        plan.reason = Some("package projects require scip-typescript 0.4.0".into());
        return Ok(plan);
    }
    if inputs
        .config
        .iter()
        .chain(&inputs.dependencies)
        .find(|file| file.path == "package.json")
        .is_some_and(|file| {
            !serde_json::from_slice::<Value>(&file.bytes).is_ok_and(|value| value.is_object())
        })
    {
        plan.reason = Some("workspace declaration cannot be read".into());
        return Ok(plan);
    }
    plan.configs = inputs
        .config
        .iter()
        .filter(|file| project_config(&file.path) && owner(&plan.members, &file.path).is_some())
        .map(|file| file.path.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut authored: BTreeSet<_> = references
        .value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    authored.insert(selected.expect("selected captured project").to_owned());
    let eligible: Vec<_> = plan
        .members
        .iter()
        .filter(|member| {
            let own = format!("{member}/tsconfig.json");
            plan.configs.binary_search(&own).is_ok() && !authored.contains(&own)
        })
        .cloned()
        .collect();
    plan.slots = eligible.iter().take(MAX_CANDIDATES).cloned().collect();
    for member in eligible.iter().skip(MAX_CANDIDATES) {
        (preparation.check)()?;
        plan.skipped.push(skipped(
            member,
            SkipReason::Limit,
            "more than 256 eligible package projects",
        ));
    }
    let mut scripts_by_member: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if !plan.slots.is_empty() {
        for source in preparation.scripts {
            (preparation.check)()?;
            if let Some(member) = owner(&plan.members, source) {
                scripts_by_member
                    .entry(member.to_owned())
                    .or_default()
                    .push(source.clone());
            }
        }
    }
    let mut accepted = BTreeMap::new();
    let mut accepted_inheritors = Vec::new();
    for member in plan.slots.clone() {
        (preparation.check)()?;
        let mut attempted = BTreeSet::new();
        let prepared = match prepare_member(
            &member,
            inputs,
            authored_rules,
            workspace,
            &mut plan,
            &mut attempted,
            &mut Preparation {
                scripts: scripts_by_member
                    .get(&member)
                    .map_or(&[][..], Vec::as_slice),
                check: preparation.check,
            },
        ) {
            Err(error) if !error.is::<PackageConfigError>() => return Err(error),
            prepared => prepared,
        };
        let result = prepared.and_then(|prepared| {
            let mut transaction = accepted.clone();
            adopt_overlay(&mut transaction, &prepared.files, MAX_OVERLAY_BYTES)?;
            preserve_package_includes(
                inputs,
                authored_rules,
                &mut transaction,
                accepted_inheritors
                    .iter()
                    .chain(&prepared.inheritors)
                    .map(String::as_str),
                preparation.check,
            )?;
            Ok((transaction, prepared.inheritors))
        });
        match result {
            Ok((transaction, inheritors)) => {
                accepted = transaction;
                accepted_inheritors.extend(inheritors);
                plan.candidates.push(member);
            }
            Err(error) => {
                let error = error.downcast::<PackageConfigError>()?;
                plan.skipped_configs.extend(attempted);
                plan.skipped
                    .push(skipped(&member, error.reason, error.detail));
            }
        }
    }
    plan.replaces = accepted
        .keys()
        .filter(|path| !path.split('/').any(|part| part == "node_modules"))
        .cloned()
        .collect();
    plan.skipped.sort_by(|a, b| a.path.cmp(&b.path));
    plan.overlay = accepted
        .into_iter()
        .map(|(to, bytes)| {
            let sha256 = hex::encode(Sha256::digest(&bytes));
            FrozenOverlay {
                entry: Overlay {
                    from: format!("overlay/{sha256}.json"),
                    to,
                    sha256,
                },
                bytes,
            }
        })
        .collect();
    Ok(plan)
}

fn failure(reason: SkipReason, detail: impl Into<String>) -> PackageConfigError {
    PackageConfigError {
        reason,
        detail: detail.into(),
    }
}

fn nearest_manifest<'a>(inputs: &'a RetainedInputs, source: &str) -> Option<&'a RootInput> {
    let mut dir = source.rsplit_once('/').map_or("", |(dir, _)| dir);
    loop {
        let path = if dir.is_empty() {
            "package.json".to_owned()
        } else {
            format!("{dir}/package.json")
        };
        if let Some(file) = inputs
            .config
            .iter()
            .chain(&inputs.dependencies)
            .find(|file| file.path == path)
        {
            return Some(file);
        }
        if dir.is_empty() {
            return None;
        }
        dir = dir.rsplit_once('/').map_or("", |(dir, _)| dir);
    }
}

/// Node replaces invalid UTF-8 and accepts unpaired JSON surrogates; serde_json does neither.
/// A malformed manifest that both parsers reject still supplies the stock anonymous identity.
fn incompatible_manifest(bytes: &[u8]) -> bool {
    // The pinned parser exposes its recursion bound as Syntax, without a separate public code.
    fn recursion_limit(error: &serde_json::Error) -> bool {
        error.is_syntax()
            && error
                .to_string()
                .starts_with("recursion limit exceeded at line ")
    }
    if bytes == crate::skipped_config::PLACEHOLDER {
        return true;
    }
    let manifest = match serde_json::from_slice::<Value>(bytes) {
        Ok(value) => value,
        Err(error) if recursion_limit(&error) => return true,
        Err(_) => {
            let mut node_text = String::from_utf8_lossy(bytes).into_owned().into_bytes();
            let mut at = 0;
            while at + 1 < node_text.len() {
                if node_text[at] != b'\\' {
                    at += 1;
                    continue;
                }
                if node_text[at + 1] == b'u' && at + 6 <= node_text.len() {
                    let code = std::str::from_utf8(&node_text[at + 2..at + 6])
                        .ok()
                        .and_then(|code| u16::from_str_radix(code, 16).ok());
                    if code.is_some_and(|code| (0xd800..=0xdfff).contains(&code)) {
                        node_text[at + 2..at + 6].copy_from_slice(b"fffd");
                    }
                    at += 6;
                } else {
                    at += 2;
                }
            }
            return match serde_json::from_slice::<Value>(&node_text) {
                Ok(_) => true,
                Err(error) => recursion_limit(&error),
            };
        }
    };
    let Some(name) = manifest.get("name").and_then(Value::as_str) else {
        return false;
    };
    let version = manifest
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("HEAD");
    // Compare 0.4.0's interpolated identity with the same SCIP field parser admission uses.
    // Empty and "." fields remain equivalent; do not reject compatible whitespace by guesswork.
    fn spelling(text: &str) -> &str {
        if text.is_empty() { "." } else { text }
    }
    fn expected(text: &str) -> &str {
        if text == "." { "" } else { text }
    }
    let symbol = format!(
        "scip-typescript npm {} {} marker/",
        spelling(name),
        spelling(version)
    );
    !scip::symbol::parse_symbol(&symbol).is_ok_and(|symbol| {
        symbol.package.as_ref().is_some_and(|package| {
            package.manager == "npm"
                && package.name == expected(name)
                && package.version == expected(version)
        })
    })
}

struct PreparedMember {
    files: Vec<RootInput>,
    inheritors: Vec<String>,
}

fn prepare_member(
    member: &str,
    inputs: &RetainedInputs,
    authored_rules: &Rules,
    workspace: &Path,
    plan: &mut Plan,
    attempted: &mut BTreeSet<String>,
    preparation: &mut Preparation<'_>,
) -> Result<PreparedMember> {
    let members = &plan.members;
    let configs = &plan.configs;
    let charged = &mut plan.charged_configs;
    enum Task {
        Project(String),
        Reference(String, Value),
    }
    let mut pending = vec![Task::Project(format!("{member}/tsconfig.json"))];
    let mut projects = Vec::new();
    let mut inheritors = Vec::new();
    while let Some(task) = pending.pop() {
        (preparation.check)()?;
        let path = match task {
            Task::Project(path) => path,
            Task::Reference(from, reference) => {
                let target = reference
                    .get("path")
                    .and_then(Value::as_str)
                    .and_then(|specifier| tsconfig::package_reference(&from, specifier))
                    .ok_or_else(|| {
                        failure(
                            SkipReason::Reference,
                            format!("{from}: invalid project reference"),
                        )
                    })?;
                match owner(members, &target) {
                    Some(other) if other != member => continue,
                    Some(_)
                        if project_config(&target) && configs.binary_search(&target).is_ok() =>
                    {
                        pending.push(Task::Project(target));
                        continue;
                    }
                    _ => {
                        return Err(failure(
                            SkipReason::Reference,
                            format!("{from} references unlisted or nonmember {target}"),
                        )
                        .into());
                    }
                }
            }
        };
        if attempted.contains(&path) {
            continue;
        }
        if !charged.contains(&path) && charged.len() == MAX_CONFIGS {
            return Err(failure(
                SkipReason::Limit,
                "more than 256 distinct package project configs",
            )
            .into());
        }
        charged.insert(path.clone());
        attempted.insert(path.clone());
        let file = inputs
            .config
            .iter()
            .find(|file| file.path == path)
            .ok_or_else(|| failure(SkipReason::Config, format!("{path} is not captured")))?;
        let config = crate::jsonc::parse_jsonc(&file.bytes)
            .filter(Value::is_object)
            .ok_or_else(|| failure(SkipReason::Config, format!("{path} is not a JSON object")))?;
        projects.push(path.clone());
        // A project without extends cannot inherit a later include overlay. Keep every
        // potential inheritor, regardless of lookup kind, base location or ownership.
        if config.get("extends").is_some_and(|value| !value.is_null()) {
            inheritors.push(path.clone());
        }
        let references = match config.get("references") {
            None | Some(Value::Null) => continue,
            Some(Value::Array(references)) => references,
            _ => {
                return Err(failure(
                    SkipReason::Reference,
                    format!("{path}: references is not an array"),
                )
                .into());
            }
        };
        pending.extend(
            references
                .iter()
                .rev()
                .cloned()
                .map(|reference| Task::Reference(path.clone(), reference)),
        );
    }
    let mut checked_manifests = BTreeSet::new();
    for source in preparation.scripts {
        (preparation.check)()?;
        if let Some(manifest) = nearest_manifest(inputs, source)
            && checked_manifests.insert(&manifest.path)
            && incompatible_manifest(&manifest.bytes)
        {
            return Err(failure(
                SkipReason::Config,
                format!(
                    "{} cannot supply a compatible package identity",
                    manifest.path
                ),
            )
            .into());
        }
    }
    let files = tsconfig::package_presets(inputs, workspace, &projects, preparation.check)?;
    let mut staged = BTreeMap::new();
    adopt_overlay(&mut staged, &files, MAX_OVERLAY_BYTES)?;
    let mut rules = authored_rules.clone();
    install_view(&mut rules, &files);
    let mut replacements = Vec::new();
    for project in &projects {
        (preparation.check)()?;
        match tsconfig::prepare_package_config_overlay(inputs, &rules, project) {
            Ok(Some(file)) => {
                adopt_overlay(&mut staged, std::slice::from_ref(&file), MAX_OVERLAY_BYTES)?;
                replacements.push(file);
            }
            Ok(None) => {}
            Err(error) => {
                return Err(error);
            }
        }
    }
    install_view(&mut rules, &replacements);
    // The package's own entry widening must be local too, including through same-package
    // references. With all widenings visible, preserve each inheritor's original include.
    for project in &projects {
        (preparation.check)()?;
        match tsconfig::prepare_package_config_overlay(inputs, &rules, project) {
            Ok(Some(file)) => {
                adopt_overlay(&mut staged, std::slice::from_ref(&file), MAX_OVERLAY_BYTES)?
            }
            Ok(None) => {}
            Err(error) => {
                return Err(error);
            }
        }
    }
    Ok(PreparedMember {
        files: staged
            .into_iter()
            .map(|(path, bytes)| RootInput { path, bytes })
            .collect(),
        inheritors,
    })
}

/// All overlays are installed together. When a base arrives, protect earlier inheritors;
/// when an inheritor arrives, its accepted bases are already visible in the proposed view.
/// Every inheritor below was already charged and prepared successfully; this is a pure include
/// check over retained/frozen bytes, not another reference walk or installed-preset lookup.
/// Projects without extends were widened locally and cannot inherit a later overlay, so
/// they never need this global recheck. Package overlays do not add extends to such projects.
///
/// Each check sees the same complete snapshot. Entry widenings are already present, and the
/// only new copies restore original includes, so they cannot introduce further widening.
/// This needs no dependency ordering or fixed-point loop. At most 256 candidates each check
/// at most 256 distinct projects, with the existing bounded include walk and overlay cap.
/// A failed transaction leaves all earlier accepted packages and their protections intact.
fn preserve_package_includes<'a>(
    inputs: &RetainedInputs,
    authored_rules: &Rules,
    transaction: &mut BTreeMap<String, Vec<u8>>,
    projects: impl Iterator<Item = &'a str>,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    let mut projects = projects.peekable();
    if projects.peek().is_none() {
        return Ok(());
    }
    let mut view = authored_rules.clone();
    for (path, bytes) in transaction.iter() {
        check()?;
        let path = format!("worktree/{path}");
        view.generated.retain(|generated| generated.path != path);
        view.generated.push(Generated {
            path,
            bytes: bytes.clone(),
            default_only: false,
            executable: false,
        });
    }
    for project in projects {
        check()?;
        let replacement = tsconfig::prepare_package_config_overlay(inputs, &view, project)
            .map_err(|error| {
                error
                    .downcast::<PackageConfigError>()
                    .unwrap_or_else(|error| failure(SkipReason::Config, error.to_string()))
            })?;
        if let Some(replacement) = replacement {
            adopt_overlay(
                transaction,
                std::slice::from_ref(&replacement),
                MAX_OVERLAY_BYTES,
            )?;
        }
    }
    Ok(())
}

fn install_view(rules: &mut Rules, files: &[RootInput]) {
    for file in files {
        let path = format!("worktree/{}", file.path);
        rules.generated.retain(|generated| generated.path != path);
        rules.generated.push(Generated {
            path,
            bytes: file.bytes.clone(),
            default_only: false,
            executable: false,
        });
    }
}

/// Check the whole transaction before adopting a single destination. Equal bytes coalesce;
/// a conflicting later package never removes any earlier package's frozen input.
pub(super) fn adopt_overlay(
    accepted: &mut BTreeMap<String, Vec<u8>>,
    files: &[RootInput],
    max_bytes: usize,
) -> Result<(), PackageConfigError> {
    let mut staged: BTreeMap<&str, &[u8]> = BTreeMap::new();
    for file in files {
        if staged
            .get(file.path.as_str())
            .is_some_and(|bytes| *bytes != file.bytes.as_slice())
            || accepted
                .get(&file.path)
                .is_some_and(|bytes| bytes != &file.bytes)
        {
            return Err(failure(
                SkipReason::Preset,
                format!("conflicting package overlay at {}", file.path),
            ));
        }
        staged.insert(file.path.as_str(), file.bytes.as_slice());
    }
    let existing: usize = accepted.values().map(Vec::len).sum();
    let extra: usize = staged
        .iter()
        .filter_map(|(path, bytes)| (!accepted.contains_key(*path)).then_some(bytes.len()))
        .sum();
    if existing.saturating_add(extra) > max_bytes {
        return Err(failure(SkipReason::Limit, "package overlay exceeds 16 MiB"));
    }
    for (path, bytes) in staged {
        accepted
            .entry(path.to_owned())
            .or_insert_with(|| bytes.to_vec());
    }
    Ok(())
}

impl Plan {
    pub(crate) fn table(&self) -> Table {
        Table {
            version: 1,
            producer: "0.4.0".into(),
            members: self.members.clone(),
            candidates: self.candidates.clone(),
            configs: self.configs.clone(),
            replaces: self.replaces.clone(),
            overlay: self.overlay.iter().map(|file| file.entry.clone()).collect(),
            configs_left: (MAX_CONFIGS - self.skipped_configs.len()) as u32,
            generated: false,
        }
    }

    pub(crate) fn summary(&self, report: Option<&Report>) -> PackageProjectsSummary {
        let mut all = self.skipped.clone();
        if let Some(report) = report {
            all.extend(
                report
                    .skipped
                    .iter()
                    .map(|(path, reason, detail)| skipped(path, *reason, detail)),
            );
        }
        all.sort_by(|a, b| a.path.cmp(&b.path));
        let mut skip_totals = BTreeMap::new();
        for skip in &all {
            *skip_totals.entry(skip.reason).or_default() += 1;
        }
        all.truncate(MAX_REPORTED_SKIPS);
        PackageProjectsSummary {
            tried: report.map_or(0, |report| report.tried),
            configs: self.skipped_configs.len() as u64 + report.map_or(0, |report| report.configs),
            nothing_to_add: report.map_or(0, |report| report.nothing_to_add),
            ran: report.map_or_else(Vec::new, |report| report.ran.clone()),
            authored: report.map(|report| report.authored),
            skip_totals,
            skipped: all,
            reason: self.reason.clone(),
            batch_reason: None,
        }
    }

    pub(crate) fn setting_value(&self) -> Value {
        let summary = self.summary(None);
        let mut value = json!({ "candidates": self.candidates, "skipped": summary.skipped, "skipTotals": summary.skip_totals });
        if let Some(reason) = &self.reason {
            value["reason"] = Value::from(reason.clone());
        }
        value
    }
}
