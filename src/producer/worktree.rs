//! The controlled worktree (D1): written into private run state from one
//! retained native revision only, so a mixed basis cannot occur.
//!
//! One map keyed by relative path: every document of the retained revision,
//! then every present entry of the retained config component, then every
//! present entry of the dependency component. The first insert of a path
//! wins. The row then removes its omissions and adds its generated files.
//!
//! A row that runs in the checkout itself (#1528) gets no worktree: its run binds the same
//! retained revision as a [`Binding`] and checks the checkout against it before and after the
//! producer runs.

use super::package_projects::{self, AuthoredOutcome, Plan, Report, SkipReason};
use super::profiles::{BinLink, Rules};
/// The controlled-profile input digest, at its old path for the tests that name it there.
#[cfg(test)]
pub(crate) use crate::producer_profiles::context_hash;
use crate::producer_profiles::{check_cancel, omission, replaced, supplied};
/// A root input, at its old path.
pub use crate::root_inputs::RootInput;
use crate::store::NativeReader;
use anyhow::{Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

/// The retained revision as the worktree needs it.
pub trait RetainedSource {
    /// Every document's path and exact retained bytes, one at a time.
    fn each_document(&self, visit: &mut dyn FnMut(&str, Vec<u8>) -> Result<()>) -> Result<()>;
    /// The retained config and dependency components.
    fn components(&self) -> Result<(Vec<Value>, Vec<Value>)>;
}

impl RetainedSource for NativeReader<'_> {
    fn each_document(&self, visit: &mut dyn FnMut(&str, Vec<u8>) -> Result<()>) -> Result<()> {
        let mut inventory = self.inventory()?;
        while let Some(document) = inventory.next_document()? {
            let bytes = self.source_bytes(&document)?;
            visit(&document.key.path, bytes)?;
        }
        Ok(())
    }

    fn components(&self) -> Result<(Vec<Value>, Vec<Value>)> {
        let (_toolchain, config, dependencies) = self.retained_components()?;
        Ok((config, dependencies))
    }
}

/// The present entries of a retained component. Absent entries and entries
/// without a path (`nativeAdmission`) are skipped.
pub fn present_entries(entries: &[Value]) -> Result<Vec<RootInput>> {
    let mut out = Vec::new();
    for entry in entries {
        if entry["type"] != "present" {
            continue;
        }
        let (Some(path), Some(bytes)) = (entry["path"].as_str(), entry["bytes"].as_str()) else {
            continue;
        };
        out.push(RootInput {
            path: path.to_owned(),
            bytes: hex::decode(bytes).context("retained root input bytes")?,
        });
    }
    Ok(out)
}

/// The retained root inputs of one revision.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RetainedInputs {
    pub config: Vec<RootInput>,
    pub dependencies: Vec<RootInput>,
}

/// Package-only inputs are not part of the authored rules. Their destinations are installed
/// by the batch wrapper only after stock indexing has finished.
#[derive(Clone, Debug)]
pub struct PackageInputs {
    pub(crate) plan: Plan,
    table: Vec<u8>,
}

pub(crate) const PACKAGE_INPUT_DIR: &str = "producer-config/package-projects";
pub(crate) const PACKAGE_REPORT: &str = "package-projects-report.json";
pub(crate) const PACKAGE_SETTING: &str = "typescript.packageProjects";
pub(crate) const PACKAGE_BATCH_REASON: &str = "package_projects_require_batch";
pub(crate) const PACKAGE_DRIVER: &[u8] = include_bytes!("drivers/scip-typescript-packages.cjs");
const PACKAGE_DRIVER_SHA256: &str = env!("TRELLIS_TS_PACKAGES_DRIVER_SHA256");

impl PackageInputs {
    pub(crate) fn new(plan: Plan) -> Result<Self> {
        let table = serde_json::to_vec(&plan.table())?;
        Ok(Self { plan, table })
    }

    pub(crate) fn has_candidates(&self) -> bool {
        !self.plan.candidates.is_empty()
    }

    /// Everything package planning froze, in the full plan only. Content hashes bind the
    /// separately held bytes just as the authored generated-file listing does.
    pub(crate) fn binding(&self) -> Value {
        serde_json::json!({
            "members": self.plan.members,
            "slots": self.plan.slots,
            "configs": self.plan.configs,
            "chargedConfigs": self.plan.charged_configs,
            "skippedConfigs": self.plan.skipped_configs,
            "omittedInputs": self.plan.omitted_inputs,
            "table": self.plan.table(),
            "tableSha256": hex::encode(Sha256::digest(&self.table)),
            "driverSha256": PACKAGE_DRIVER_SHA256,
        })
    }

    pub(crate) fn apply_omissions(&self, rules: &mut Rules) {
        for path in &self.plan.omitted_inputs {
            if crate::producer_profiles::omission(rules, path).is_none() {
                rules.omit.push(super::profiles::Omission {
                    path: path.clone().into(),
                    reason: "unread package-only config; package skipped during planning".into(),
                });
            }
        }
    }

    pub(crate) fn materialize(&self, run_dir: &Path, cancel: &AtomicBool) -> Result<()> {
        if !self.has_candidates() {
            return Ok(());
        }
        let dir = run_dir.join(PACKAGE_INPUT_DIR);
        check_cancel(cancel)?;
        write_new(&dir.join("table.json"), &self.table)?;
        write_new(&dir.join("driver.cjs"), PACKAGE_DRIVER)?;
        let mut sources = std::collections::BTreeSet::new();
        for file in &self.plan.overlay {
            check_cancel(cancel)?;
            if sources.insert(&file.entry.from) {
                write_new(&dir.join(&file.entry.from), &file.bytes)?;
            }
        }
        Ok(())
    }

    pub(crate) fn summary(
        &self,
        report: Option<&Report>,
    ) -> crate::producer_records::PackageProjectsSummary {
        use crate::producer_records::{
            PackageProjectSkipReason as Reason, PackageProjectsAuthored,
        };
        let summary = self.plan.summary(report);
        let reason = |reason: SkipReason| match reason {
            SkipReason::Config => Reason::Config,
            SkipReason::Reference => Reason::Reference,
            SkipReason::Preset => Reason::Preset,
            SkipReason::Identity => Reason::Identity,
            SkipReason::Limit => Reason::Limit,
            SkipReason::Failed => Reason::Failed,
        };
        crate::producer_records::PackageProjectsSummary {
            tried: summary.tried,
            configs: summary.configs,
            nothing_to_add: summary.nothing_to_add,
            ran: summary.ran,
            authored: summary.authored.map(|outcome| match outcome {
                AuthoredOutcome::Documents => PackageProjectsAuthored::Documents,
                AuthoredOutcome::Empty => PackageProjectsAuthored::Empty,
                AuthoredOutcome::Invalid => PackageProjectsAuthored::Invalid,
            }),
            skip_totals: summary
                .skip_totals
                .into_iter()
                .map(|(key, count)| (reason(key), count))
                .collect(),
            skipped: summary
                .skipped
                .into_iter()
                .map(|skip| crate::producer_records::PackageProjectSkip {
                    path: skip.path,
                    reason: reason(skip.reason),
                    detail: skip.detail,
                })
                .collect(),
            reason: summary.reason,
            batch_reason: self
                .has_candidates()
                .then(|| PACKAGE_BATCH_REASON.to_owned()),
        }
    }

    /// Read only a completed, bounded driver report. It is retained under `out/`, not in the
    /// input area removed at the end of the producer phase.
    pub(crate) fn read_report(&self, output_dir: &Path) -> Result<Report> {
        self.read_report_for(output_dir, false)
    }

    pub(crate) fn read_empty_failure_report(&self, output_dir: &Path) -> Result<Report> {
        self.read_report_for(output_dir, true)
    }

    fn read_report_for(&self, output_dir: &Path, empty_failure: bool) -> Result<Report> {
        use std::io::Read;
        let path = output_dir.join(PACKAGE_REPORT);
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .context("producer_output_invalid: package report missing")?;
        anyhow::ensure!(
            file.metadata()?.is_file(),
            "producer_output_invalid: package report is not a file"
        );
        // At most one result per candidate, its captured path, 200 Unicode characters of
        // detail and the fixed JSON/accounting fields. No repository-sized read is needed.
        let max = serde_json::to_vec(&self.plan.candidates)?.len()
            + package_projects::MAX_CANDIDATES
                * (package_projects::MAX_SKIP_DETAIL_CHARS * 12 + 128)
            + 4096;
        let mut bytes = Vec::new();
        file.take(max as u64 + 1).read_to_end(&mut bytes)?;
        anyhow::ensure!(
            bytes.len() <= max,
            "producer_output_invalid: package report bound"
        );
        let report: Report = serde_json::from_slice(&bytes)
            .context("producer_output_invalid: malformed package report")?;
        if empty_failure {
            self.validate_report_for(&report, true)?;
        } else {
            self.validate_report(&report)?;
        }
        Ok(report)
    }

    pub(crate) fn validate_report(&self, report: &Report) -> Result<()> {
        self.validate_report_for(report, false)
    }

    fn validate_report_for(&self, report: &Report, empty_failure: bool) -> Result<()> {
        use std::collections::BTreeSet;
        let invalid = || anyhow::anyhow!("producer_output_invalid: inconsistent package report");
        anyhow::ensure!(report.version == 1, invalid());
        anyhow::ensure!(report.authored != AuthoredOutcome::Invalid, invalid());
        anyhow::ensure!(
            report.tried == self.plan.candidates.len() as u64
                && report.configs <= self.plan.table().configs_left as u64
                && report.configs
                    <= (self.plan.charged_configs.len() - self.plan.skipped_configs.len()) as u64
                && report.nothing_to_add <= report.tried
                && report.configs
                    >= report.ran.len() as u64
                        + report.nothing_to_add
                        + report
                            .skipped
                            .iter()
                            .filter(|(_, reason, _)| *reason != SkipReason::Limit)
                            .count() as u64
                && report.tried
                    == report.ran.len() as u64
                        + report.skipped.len() as u64
                        + report.nothing_to_add,
            invalid()
        );
        let mut seen = BTreeSet::new();
        for (path, documents) in &report.ran {
            anyhow::ensure!(
                *documents > 0
                    && self.plan.candidates.binary_search(path).is_ok()
                    && seen.insert(path),
                invalid()
            );
        }
        for (path, _, detail) in &report.skipped {
            anyhow::ensure!(
                detail.chars().count() <= package_projects::MAX_SKIP_DETAIL_CHARS
                    && self.plan.candidates.binary_search(path).is_ok()
                    && seen.insert(path),
                invalid()
            );
        }
        if empty_failure {
            anyhow::ensure!(
                report.authored == AuthoredOutcome::Empty && report.ran.is_empty(),
                invalid()
            );
        } else {
            anyhow::ensure!(
                report.authored != AuthoredOutcome::Empty || !report.ran.is_empty(),
                invalid()
            );
        }
        Ok(())
    }
}

impl RetainedInputs {
    pub fn read(source: &dyn RetainedSource) -> Result<Self> {
        let (config, dependencies) = source.components()?;
        Ok(Self {
            config: present_entries(&config)?,
            dependencies: present_entries(&dependencies)?,
        })
    }
}

/// A listed file: its path and content hash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listed {
    pub path: String,
    pub sha256: String,
}

/// What the plan shows of the worktree's non-source files.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Layout {
    pub config: Vec<Listed>,
    pub dependency_manifests: Vec<Listed>,
    pub omitted: Vec<(String, String)>,
    pub generated: Vec<Listed>,
}

/// The listing for `rules`. Omitted paths leave the config and dependency
/// lists and appear under `omitted` once, in sorted order.
pub fn layout(inputs: &RetainedInputs, rules: &Rules) -> Layout {
    let mut present = std::collections::BTreeSet::new();
    let mut list = |files: &[RootInput]| -> Vec<Listed> {
        files
            .iter()
            .filter(|file| {
                supplied(rules, &file.path, present.contains(&file.path))
                    && present.insert(file.path.clone())
            })
            .map(|file| Listed {
                path: file.path.clone(),
                sha256: file.sha256(),
            })
            .collect()
    };
    let mut omitted: BTreeMap<String, String> = BTreeMap::new();
    for file in inputs.config.iter().chain(&inputs.dependencies) {
        if let Some(omission) = omission(rules, &file.path) {
            omitted.insert(file.path.clone(), omission.reason.to_owned());
        }
    }
    let config = list(&inputs.config);
    let dependency_manifests = list(&inputs.dependencies);
    Layout {
        config,
        dependency_manifests,
        omitted: omitted.into_iter().collect(),
        generated: rules
            .generated
            .iter()
            .filter(|file| !replaced(file, |path| present.contains(path)))
            .map(|file| Listed {
                path: file.path.clone(),
                sha256: hex::encode(Sha256::digest(&file.bytes)),
            })
            .collect(),
    }
}

fn private_dirs(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .with_context(|| format!("create {}", path.display()))
}

/// Written once each, never replacing an existing file.
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    write_new_mode(path, bytes, 0o600)
}

/// `write_new` with `mode`: 0o700 for an executable wrapper script (#1510).
fn write_new_mode(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    if let Some(parent) = path.parent() {
        private_dirs(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    file.write_all(bytes)
        .with_context(|| format!("write {}", path.display()))
}

/// Write `<run_dir>/worktree/` from `source` and the row's `rules`, then the
/// row's generated files. Cancellation is checked between files. Returns the
/// number of files written under `worktree/`.
pub fn materialize(
    source: &dyn RetainedSource,
    rules: &Rules,
    run_dir: &Path,
    cancel: &AtomicBool,
) -> Result<usize> {
    let worktree = run_dir.join("worktree");
    private_dirs(&worktree)?;
    let inputs = RetainedInputs::read(source)?;
    // A config input over its cap was captured unread (#581): the producer would get the
    // placeholder as that file, so the run is refused rather than fail on it or run without it.
    if let Some(file) = inputs
        .config
        .iter()
        .chain(&inputs.dependencies)
        .find(|file| {
            file.bytes == crate::skipped_config::PLACEHOLDER
                && omission(rules, &file.path).is_none()
        })
    {
        anyhow::bail!(
            "capture_unavailable: config input {} is over the config input cap and was not read",
            file.path
        );
    }
    let mut written = std::collections::BTreeSet::new();
    let mut put = |path: &str, bytes: &[u8]| -> Result<()> {
        check_cancel(cancel)?;
        if supplied(rules, path, written.contains(path)) {
            written.insert(path.to_owned());
            write_new(&worktree.join(path), bytes)?;
        }
        Ok(())
    };
    source.each_document(&mut |path, bytes| put(path, &bytes))?;
    for file in inputs.config.iter().chain(&inputs.dependencies) {
        put(&file.path, &file.bytes)?;
    }
    let count = written.len();
    for file in &rules.generated {
        check_cancel(cancel)?;
        if !replaced(file, |path| written.contains(path)) {
            let mode = if file.executable { 0o700 } else { 0o600 };
            write_new_mode(&run_dir.join(&file.path), &file.bytes, mode)?;
        }
    }
    Ok(count)
}

/// Create `<run_dir>/bin/` holding exactly `links`.
pub fn write_bin_links(run_dir: &Path, links: &[BinLink]) -> Result<PathBuf> {
    let bin = run_dir.join("bin");
    private_dirs(&bin)?;
    for link in links {
        std::os::unix::fs::symlink(&link.target, bin.join(&link.name))
            .with_context(|| format!("link {}", link.name))?;
    }
    Ok(bin)
}

// --- A run in the checkout (#1528) ---

/// The captured tree a run in the checkout binds to: every retained document, and every
/// retained config and dependency input, by content. An input the capture found absent must
/// stay absent. A source or config input the capture admitted unread (#576, #581) holds only
/// its placeholder, so it is not compared.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Binding {
    /// Relative path to the length and SHA-256 of its retained bytes; `None` for an input the
    /// capture found absent.
    files: BTreeMap<String, Option<(u64, [u8; 32])>>,
}

/// Whether `bytes` are a placeholder a capture stores for a source it did not read.
fn skipped_source(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    crate::skipped_source::LANGUAGES
        .iter()
        .any(|language| crate::skipped_source::skipped(language, text).is_some())
}

impl Binding {
    /// The binding of the retained revision `source`. The first entry of a path wins, as in
    /// [`materialize`].
    pub fn capture(source: &dyn RetainedSource, cancel: &AtomicBool) -> Result<Self> {
        let mut files = BTreeMap::new();
        let digest = |bytes: &[u8]| Some((bytes.len() as u64, Sha256::digest(bytes).into()));
        source.each_document(&mut |path, bytes| {
            check_cancel(cancel)?;
            if !files.contains_key(path) && !skipped_source(&bytes) {
                files.insert(path.to_owned(), digest(&bytes));
            }
            Ok(())
        })?;
        let (config, dependencies) = source.components()?;
        for entry in config.iter().chain(&dependencies) {
            check_cancel(cancel)?;
            let Some(path) = entry["path"].as_str() else {
                continue;
            };
            if files.contains_key(path) {
                continue;
            }
            match (entry["type"].as_str(), entry["bytes"].as_str()) {
                (Some("absent"), _) => {
                    files.insert(path.to_owned(), None);
                }
                (Some("present"), Some(hex_bytes)) => {
                    let bytes = hex::decode(hex_bytes).context("retained root input bytes")?;
                    if bytes != crate::skipped_config::PLACEHOLDER {
                        files.insert(path.to_owned(), digest(&bytes));
                    }
                }
                _ => {}
            }
        }
        Ok(Self { files })
    }

    /// How many paths the binding holds.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether the binding holds no path.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The first path, in path order, whose live state in `workspace` differs from the
    /// binding, or `None` when the checkout still holds the captured tree. A bound file must
    /// be a regular file (opened without following a symlink and without blocking) with the
    /// same bytes; at most its retained length plus one byte is read. Any error reading it is
    /// a difference.
    pub fn first_difference(
        &self,
        workspace: &Path,
        cancel: &AtomicBool,
    ) -> Result<Option<String>> {
        for (path, expected) in &self.files {
            check_cancel(cancel)?;
            if !live_matches(&workspace.join(path), *expected) {
                return Ok(Some(path.clone()));
            }
        }
        Ok(None)
    }
}

fn live_matches(path: &Path, expected: Option<(u64, [u8; 32])>) -> bool {
    use std::io::Read;
    let Some((len, sha256)) = expected else {
        return matches!(
            fs::symlink_metadata(path),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        );
    };
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() == len)
    {
        return false;
    }
    let mut bytes = Vec::with_capacity(len as usize);
    if file.take(len + 1).read_to_end(&mut bytes).is_err() {
        return false;
    }
    bytes.len() as u64 == len && <[u8; 32]>::from(Sha256::digest(&bytes)) == sha256
}

// --- A resident server's worktree (#1417) ---

/// One retained document as a resident server's worktree sync needs it.
pub struct SyncEntry<'a> {
    pub path: &'a str,
    pub language: &'a str,
    pub content_hash: &'a str,
}

/// The retained revision as a resident server's worktree sync reads it: every document's
/// identity, and its bytes only when they are needed.
pub trait SyncSource: RetainedSource {
    #[allow(clippy::type_complexity)]
    fn each_entry(
        &self,
        visit: &mut dyn FnMut(SyncEntry<'_>, &mut dyn FnMut() -> Result<Vec<u8>>) -> Result<()>,
    ) -> Result<()>;
}

impl SyncSource for NativeReader<'_> {
    fn each_entry(
        &self,
        visit: &mut dyn FnMut(SyncEntry<'_>, &mut dyn FnMut() -> Result<Vec<u8>>) -> Result<()>,
    ) -> Result<()> {
        let mut inventory = self.inventory()?;
        while let Some(document) = inventory.next_document()? {
            let entry = SyncEntry {
                path: &document.key.path,
                language: &document.key.language,
                content_hash: &document.content_hash,
            };
            visit(entry, &mut || self.source_bytes(&document))?;
        }
        Ok(())
    }
}

/// `worktree.json` of a resident server (#1417 A2): the revision its worktree holds, the
/// revision of the driver's last completed emission, and what Trellis wrote there.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerManifest {
    pub version: u32,
    pub revision: String,
    /// The revision of the driver's last completed emission; `None` before its first.
    pub emitted: Option<String>,
    /// Every document written: path to `[language, contentHash]`.
    pub documents: BTreeMap<String, (String, String)>,
    /// Every other file written, relative to the server directory: path to SHA-256.
    pub inputs: BTreeMap<String, String>,
}

/// What a sync changed. The document lists hold only documents of `languages`, sorted.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Synced {
    pub manifest: ServerManifest,
    pub changed: Vec<String>,
    pub added: Vec<String>,
    pub deleted: Vec<String>,
    /// Documents of other languages that changed, were added or were deleted, sorted: a build
    /// script may read them (#1419).
    pub others: Vec<String>,
    /// A config, dependency or generated file differs from the previous sync's.
    pub inputs_changed: bool,
}

impl Synced {
    /// Whether the sync wrote or removed anything in the worktree.
    pub fn touched(&self) -> bool {
        !(self.changed.is_empty()
            && self.added.is_empty()
            && self.deleted.is_empty()
            && self.others.is_empty()
            && !self.inputs_changed)
    }
}

/// Replace `path` with `bytes`, creating its private parents.
fn write_replace(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        private_dirs(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    file.write_all(bytes)
        .with_context(|| format!("write {}", path.display()))
}

fn remove_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Bring `<server>/worktree/` (and the row's generated files under `server`) to `source`, as
/// [`materialize`] would write a run's worktree, rewriting only what differs from `previous`.
/// With no `previous`, the directory is new and everything is written.
pub fn sync_server(
    source: &dyn SyncSource,
    rules: &Rules,
    server: &Path,
    previous: Option<&ServerManifest>,
    languages: &[&str],
    revision: &str,
    cancel: &AtomicBool,
) -> Result<Synced> {
    sync_scoped(
        source, rules, server, previous, languages, revision, None, cancel,
    )
}

/// The path of checkout path `path` in a worktree of `scope`: the whole checkout (`None`), or
/// only the directory `scope`, which is then the worktree's root (#1636).
pub fn scoped<'a>(scope: Option<&str>, path: &'a str) -> Option<&'a str> {
    match scope {
        None => Some(path),
        Some(dir) => path.strip_prefix(dir)?.strip_prefix('/'),
    }
}

/// [`sync_server`] for a worktree that holds only the files under the checkout directory
/// `scope`, at their paths below it, when it is `Some` (a nested Cargo workspace analysed
/// alone, #1636). The manifest and the step name worktree paths.
#[allow(clippy::too_many_arguments)]
pub fn sync_scoped(
    source: &dyn SyncSource,
    rules: &Rules,
    server: &Path,
    previous: Option<&ServerManifest>,
    languages: &[&str],
    revision: &str,
    scope: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Synced> {
    let worktree = server.join("worktree");
    private_dirs(&worktree)?;
    let inputs = RetainedInputs::read(source)?;
    if let Some(file) = inputs
        .config
        .iter()
        .chain(&inputs.dependencies)
        .find(|file| {
            file.bytes == crate::skipped_config::PLACEHOLDER
                && omission(rules, &file.path).is_none()
                && scoped(scope, &file.path).is_some()
        })
    {
        anyhow::bail!(
            "capture_unavailable: config input {} is over the config input cap and was not read",
            file.path
        );
    }
    let empty = ServerManifest::default();
    let old = previous.unwrap_or(&empty);
    let mut synced = Synced::default();
    let mut documents = BTreeMap::new();
    source.each_entry(&mut |entry, bytes| {
        check_cancel(cancel)?;
        let Some(path) = scoped(scope, entry.path) else {
            return Ok(());
        };
        if !supplied(rules, entry.path, documents.contains_key(path)) {
            return Ok(());
        }
        let value = (entry.language.to_owned(), entry.content_hash.to_owned());
        let before = old.documents.get(path);
        if before != Some(&value) {
            write_replace(&worktree.join(path), &bytes()?)?;
            if languages.contains(&entry.language) {
                let list = if before.is_some() {
                    &mut synced.changed
                } else {
                    &mut synced.added
                };
                list.push(path.to_owned());
            } else {
                synced.others.push(path.to_owned());
            }
        }
        documents.insert(path.to_owned(), value);
        Ok(())
    })?;
    for (path, (language, _)) in &old.documents {
        if !documents.contains_key(path) {
            check_cancel(cancel)?;
            remove_file(&worktree.join(path))?;
            if languages.contains(&language.as_str()) {
                synced.deleted.push(path.clone());
            } else {
                synced.others.push(path.clone());
            }
        }
    }
    // The config and dependency inputs a document path did not claim, then the generated files.
    let mut wanted: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for file in inputs.config.iter().chain(&inputs.dependencies) {
        let Some(path) = scoped(scope, &file.path) else {
            continue;
        };
        let claimed =
            documents.contains_key(path) || wanted.contains_key(&format!("worktree/{path}"));
        if supplied(rules, &file.path, claimed) {
            wanted.insert(format!("worktree/{path}"), file.bytes.clone());
        }
    }
    for file in &rules.generated {
        let present = |path: &str| {
            documents.contains_key(path) || wanted.contains_key(&format!("worktree/{path}"))
        };
        if !replaced(file, present) {
            wanted.insert(file.path.clone(), file.bytes.clone());
        }
    }
    let mut written = BTreeMap::new();
    for (path, bytes) in &wanted {
        check_cancel(cancel)?;
        let sha = hex::encode(Sha256::digest(bytes));
        if old.inputs.get(path) != Some(&sha) {
            write_replace(&server.join(path), bytes)?;
        }
        written.insert(path.clone(), sha);
    }
    for path in old.inputs.keys() {
        let document = path
            .strip_prefix("worktree/")
            .is_some_and(|path| documents.contains_key(path));
        if !written.contains_key(path) && !document {
            remove_file(&server.join(path))?;
        }
    }
    synced.inputs_changed = previous.is_some() && old.inputs != written;
    synced.changed.sort();
    synced.added.sort();
    synced.deleted.sort();
    synced.others.sort();
    synced.manifest = ServerManifest {
        version: 1,
        revision: revision.to_owned(),
        emitted: old.emitted.clone(),
        documents,
        inputs: written,
    };
    Ok(synced)
}

// --- A resident server in the checkout (#1547) ---

/// The most directory entries one walk for the live build logic looks at, the most files it
/// hashes, and the most bytes it reads; past any bound live build logic is not tracked (a
/// documented limit the periodic reconciliation full corrects).
const LIVE_ENTRIES: usize = 500_000;
const LIVE_FILES: usize = 4_096;
const LIVE_BYTES: u64 = 64 << 20;
/// The `inputs` key that stands for live build logic past a bound.
const LIVE_UNBOUNDED: &str = "live:(over bound)";

/// The step of a resident server that runs in the checkout (#1547; the checkout is bound to the
/// captured revision by a [`Binding`], so nothing is written). The manifest's `documents` come
/// from the captured inventory, exactly as [`sync_server`] would record them, so the step's
/// changed, added and deleted documents are the same; its `inputs` are what the build reads
/// besides documents: the captured config and dependency inputs by SHA-256, and the live Gradle
/// build logic the capture does not retain ([`live_build_logic`], keys `live:<path>`). Any
/// difference in `inputs` from `previous` is `inputs_changed`.
pub fn sync_checkout(
    source: &dyn SyncSource,
    previous: Option<&ServerManifest>,
    languages: &[&str],
    revision: &str,
    workspace: &Path,
    cancel: &AtomicBool,
) -> Result<Synced> {
    let (mut synced, documents) = document_step(source, previous, languages, cancel)?;
    let old_inputs = previous.map(|previous| &previous.inputs);
    let retained = RetainedInputs::read(source)?;
    let mut inputs: BTreeMap<String, String> = retained
        .config
        .iter()
        .chain(&retained.dependencies)
        .map(|file| (file.path.clone(), hex::encode(Sha256::digest(&file.bytes))))
        .collect();
    inputs.extend(live_build_logic(workspace, cancel)?);
    synced.inputs_changed = old_inputs.is_some_and(|old| *old != inputs);
    synced.manifest = ServerManifest {
        version: 1,
        revision: revision.to_owned(),
        emitted: previous.and_then(|previous| previous.emitted.clone()),
        documents,
        inputs,
    };
    Ok(synced)
}

/// Every captured document by path: its language and content hash, as `worktree.json` records
/// them.
pub type Documents = BTreeMap<String, (String, String)>;

/// The documents of `languages` that changed, were added or were deleted between `previous`
/// and `source`, and every other language's among `others`, each sorted; and the documents
/// `source` holds. Nothing is read or written but the captured identities.
pub fn document_step(
    source: &dyn SyncSource,
    previous: Option<&ServerManifest>,
    languages: &[&str],
    cancel: &AtomicBool,
) -> Result<(Synced, Documents)> {
    let empty = ServerManifest::default();
    let old = previous.unwrap_or(&empty);
    let mut synced = Synced::default();
    let mut documents = BTreeMap::new();
    source.each_entry(&mut |entry, _bytes| {
        check_cancel(cancel)?;
        if documents.contains_key(entry.path) {
            return Ok(());
        }
        let value = (entry.language.to_owned(), entry.content_hash.to_owned());
        let before = old.documents.get(entry.path);
        if before != Some(&value) {
            if languages.contains(&entry.language) {
                let list = if before.is_some() {
                    &mut synced.changed
                } else {
                    &mut synced.added
                };
                list.push(entry.path.to_owned());
            } else {
                synced.others.push(entry.path.to_owned());
            }
        }
        documents.insert(entry.path.to_owned(), value);
        Ok(())
    })?;
    for (path, (language, _)) in &old.documents {
        if !documents.contains_key(path) {
            if languages.contains(&language.as_str()) {
                synced.deleted.push(path.clone());
            } else {
                synced.others.push(path.clone());
            }
        }
    }
    synced.changed.sort();
    synced.added.sort();
    synced.deleted.sort();
    synced.others.sort();
    Ok((synced, documents))
}

/// Whether `relative` (a checkout path) is Gradle build logic a warm build reads but the capture
/// does not retain (#1528 item 6's live-only set): anything under the root `buildSrc/` or
/// `gradle/`, the root `gradlew`, and every `settings.gradle(.kts)`, `gradle.properties`,
/// `*.gradle` and `*.gradle.kts`.
pub fn is_build_logic(relative: &str) -> bool {
    let name = relative.rsplit('/').next().unwrap_or(relative);
    relative.starts_with("buildSrc/")
        || relative.starts_with("gradle/")
        || relative == "gradlew"
        || name == "gradle.properties"
        || name.ends_with(".gradle")
        || name.ends_with(".gradle.kts")
}

/// The live Gradle build logic of `workspace`, by SHA-256, keyed `live:<path>` (#1547). One
/// walk that enters no hidden directory, `node_modules`, `build` or `target`, follows no
/// symlink, and reads only regular files. Past [`LIVE_ENTRIES`], [`LIVE_FILES`] or
/// [`LIVE_BYTES`] the map is the single entry [`LIVE_UNBOUNDED`], the same every time: such a
/// checkout's live build logic is not tracked, rather than restarting its server at every use.
pub fn live_build_logic(workspace: &Path, cancel: &AtomicBool) -> Result<BTreeMap<String, String>> {
    let unbounded = || BTreeMap::from([(LIVE_UNBOUNDED.to_owned(), String::new())]);
    let mut out = BTreeMap::new();
    let (mut entries, mut bytes) = (0_usize, 0_u64);
    let mut stack = vec![(workspace.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        check_cancel(cancel)?;
        let listing = match fs::read_dir(&dir) {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("read {}", dir.display())),
        };
        for entry in listing {
            let entry = entry?;
            entries += 1;
            if entries > LIVE_ENTRIES {
                return Ok(unbounded());
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if !(name.starts_with('.')
                    || matches!(name.as_str(), "node_modules" | "build" | "target"))
                {
                    stack.push((entry.path(), relative));
                }
            } else if kind.is_file() && is_build_logic(&relative) {
                let length = entry.metadata()?.len();
                bytes += length;
                if out.len() >= LIVE_FILES || bytes > LIVE_BYTES {
                    return Ok(unbounded());
                }
                let content = fs::read(entry.path())
                    .with_context(|| format!("read {}", entry.path().display()))?;
                out.insert(
                    format!("live:{relative}"),
                    hex::encode(Sha256::digest(&content)),
                );
            }
        }
    }
    Ok(out)
}
