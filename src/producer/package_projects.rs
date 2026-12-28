//! The plan/driver contract for TypeScript workspace package projects (#1873).
//! Table and report validation belongs to their consumers; these are the frozen v1 shapes.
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
pub(crate) fn prepare(
    inputs: &RetainedInputs,
    authored_rules: &Rules,
    project: &Setting,
    references: &Setting,
    workspace: &Path,
    producer_version: &str,
) -> Result<Plan> {
    let mut plan = Plan::default();
    let selected = project
        .value
        .as_str()
        .filter(|value| matches!(*value, "tsconfig.json" | "jsconfig.json"));
    if project.name != "typescript.project"
        || !selected.is_some_and(|path| inputs.config.iter().any(|file| file.path == path))
    {
        return Ok(plan);
    }
    if producer_version != "0.4.0" {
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
    let mut inventory = match inventory::members(&manifests, &mut work, &mut || Ok(())) {
        Ok(None) => return Ok(plan),
        Ok(Some(Declaration::Members(inventory))) => inventory,
        Ok(Some(Declaration::Unreadable)) | Err(_) => {
            plan.reason = Some("workspace declaration cannot be read".into());
            return Ok(plan);
        }
    };
    let mut members = BTreeSet::new();
    loop {
        match inventory.next(&mut work, &mut || Ok(())) {
            Ok(Some(member)) => {
                members.insert(member.dir.to_owned());
            }
            Ok(None) => break,
            Err(_) => {
                plan.reason =
                    Some("workspace declaration cannot be read within its work bound".into());
                return Ok(plan);
            }
        }
    }
    plan.members = members.into_iter().collect();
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
        plan.skipped.push(skipped(
            member,
            SkipReason::Limit,
            "more than 256 eligible package projects",
        ));
    }
    let mut accepted = BTreeMap::new();
    let mut accepted_projects = Vec::new();
    for member in plan.slots.clone() {
        let mut attempted = BTreeSet::new();
        let prepared = prepare_member(
            &member,
            inputs,
            authored_rules,
            workspace,
            &mut plan,
            &mut attempted,
        );
        let result = prepared.and_then(|prepared| {
            let mut transaction = accepted.clone();
            adopt_overlay(&mut transaction, &prepared.files, MAX_OVERLAY_BYTES)?;
            preserve_package_includes(
                inputs,
                authored_rules,
                &mut transaction,
                accepted_projects
                    .iter()
                    .chain(&prepared.projects)
                    .map(String::as_str),
            )?;
            Ok((transaction, prepared.projects))
        });
        match result {
            Ok((transaction, projects)) => {
                accepted = transaction;
                accepted_projects.extend(projects);
                plan.candidates.push(member);
            }
            Err(error) => {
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

struct PreparedMember {
    files: Vec<RootInput>,
    projects: Vec<String>,
}

fn prepare_member(
    member: &str,
    inputs: &RetainedInputs,
    authored_rules: &Rules,
    workspace: &Path,
    plan: &mut Plan,
    attempted: &mut BTreeSet<String>,
) -> Result<PreparedMember, PackageConfigError> {
    let members = &plan.members;
    let configs = &plan.configs;
    let charged = &mut plan.charged_configs;
    enum Task {
        Project(String),
        Reference(String, Value),
    }
    let mut pending = vec![Task::Project(format!("{member}/tsconfig.json"))];
    let mut projects = Vec::new();
    while let Some(task) = pending.pop() {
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
                        ));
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
            ));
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
        let references = match config.get("references") {
            None | Some(Value::Null) => continue,
            Some(Value::Array(references)) => references,
            _ => {
                return Err(failure(
                    SkipReason::Reference,
                    format!("{path}: references is not an array"),
                ));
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
    let files = tsconfig::package_presets(inputs, workspace, &projects)?;
    let mut staged = BTreeMap::new();
    adopt_overlay(&mut staged, &files, MAX_OVERLAY_BYTES)?;
    let mut rules = authored_rules.clone();
    install_view(&mut rules, &files);
    let mut replacements = Vec::new();
    for project in &projects {
        match tsconfig::prepare_package_config_overlay(inputs, &rules, project) {
            Ok(Some(file)) => {
                adopt_overlay(&mut staged, std::slice::from_ref(&file), MAX_OVERLAY_BYTES)?;
                replacements.push(file);
            }
            Ok(None) => {}
            Err(error) => {
                return Err(error
                    .downcast::<PackageConfigError>()
                    .unwrap_or_else(|error| failure(SkipReason::Config, error.to_string())));
            }
        }
    }
    install_view(&mut rules, &replacements);
    // The package's own entry widening must be local too, including through same-package
    // references. With all widenings visible, preserve each inheritor's original include.
    for project in &projects {
        match tsconfig::prepare_package_config_overlay(inputs, &rules, project) {
            Ok(Some(file)) => {
                adopt_overlay(&mut staged, std::slice::from_ref(&file), MAX_OVERLAY_BYTES)?
            }
            Ok(None) => {}
            Err(error) => {
                return Err(error
                    .downcast::<PackageConfigError>()
                    .unwrap_or_else(|error| failure(SkipReason::Config, error.to_string())));
            }
        }
    }
    Ok(PreparedMember {
        files: staged
            .into_iter()
            .map(|(path, bytes)| RootInput { path, bytes })
            .collect(),
        projects,
    })
}

/// All overlays are installed together. When a base arrives, protect earlier inheritors;
/// when an inheritor arrives, its accepted bases are already visible in the proposed view.
/// Every project below was already charged and prepared successfully; this is a pure include
/// check over retained/frozen bytes, not another reference walk or installed-preset lookup.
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
) -> Result<(), PackageConfigError> {
    let mut view = authored_rules.clone();
    for (path, bytes) in transaction.iter() {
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
