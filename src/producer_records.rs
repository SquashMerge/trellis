//! The shared vocabulary of the persisted producer records (S8, #1071): the error codes of
//! producer state, and the process identity, diagnostics and failure summary a run record
//! (`run.json`) and a run reply carry. Storage reads and writes them in
//! `store::producer_state`; the producer commands build them.
use serde::{Deserialize, Serialize};

pub const PRODUCER_STATE_CORRUPT: &str = "producer_state_corrupt";
/// Refusal for producer state that is symlinked, foreign or not private.
pub const UNSAFE_STATE: &str = "invalid_request: unsafe producer state";

/// A producer's process group, recorded with the leader's start time so a
/// later sweep never signals a reused process ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessIdentity {
    pub pgid: i32,
    pub leader_start_time: u64,
}

/// How the producer's leader process ended.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExitReport {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub signal_name: Option<String>,
}

/// Crash and bound diagnostics of one producer process group (AC5e).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Diagnostics {
    pub exit: ExitReport,
    pub duration_ms: u64,
    pub peak_rss_bytes: u64,
    /// The memory bound is sampled, never an address-space limit.
    pub memory_enforcement: String,
    pub artifact_bytes: u64,
    pub stdout_bytes: u64,
    pub stderr_bytes: u64,
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub truncated: bool,
    pub group_status: GroupStatus,
}

/// What Trellis established about the producer's process group when it stopped
/// owning it (#624). `empty` and `survived` are proven while the group ID was
/// still held; anything that cannot be proven is `unknown`, never assumed empty.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GroupStatus {
    /// Every member was signalled and only the unreaped leader was left, or, once
    /// the leader was reaped, no process had the group ID at all.
    Empty,
    /// A member was still in the group after the kill wait.
    Survived,
    /// Termination was not established: the final signal was refused or the
    /// group could not be listed, and after the reap a process still had the
    /// group ID (possibly a reuse); or ownership was never provable (crash
    /// recovery).
    #[default]
    Unknown,
}

/// The `failure` of a run reply, `run.json` and `lastRun`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Failure {
    pub reason: Option<String>,
    /// `code <n>` or `signal <NAME>`.
    pub exit: String,
    pub peak_rss_bytes: u64,
    pub stderr_lines: Vec<String>,
    /// The last ten non-empty lines of the stdout tail, bounded as `stderr_lines` (#1755): a
    /// build tool such as Maven prints its compiler's error there, with nothing on stderr.
    #[serde(default)]
    pub stdout_lines: Vec<String>,
}

/// How much of the checkout a TypeScript run covered (#1511): its documents among the
/// admitted JavaScript and TypeScript sources, and a warning when they are under
/// [`LOW_COVERAGE_PERCENT`] of them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Coverage {
    pub documents: u64,
    pub sources: u64,
    /// Uses of names that scip-typescript made up, which Trellis doesn't use to prove a target or
    /// to rule one out (#1979). Documents that Trellis settled again since their last run count 0.
    #[serde(default)]
    pub uncertain_uses: u64,
    pub warning: Option<String>,
}

/// The bounded package-project result of a TypeScript run, independent of import coverage.
/// The producer merges planning and execution skips before writing this ordinary run record.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageProjectsSummary {
    pub tried: u64,
    pub configs: u64,
    pub nothing_to_add: u64,
    pub ran: Vec<(String, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authored: Option<PackageProjectsAuthored>,
    pub skip_totals: std::collections::BTreeMap<PackageProjectSkipReason, u64>,
    pub skipped: Vec<PackageProjectSkip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_links: Option<WorkspaceLinksSummary>,
}

/// Link counts belong to the retained effort. Whole-run repeats and package retries are
/// deliberately separate; only the first twenty refused decisions are projected.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceLinksSummary {
    pub bound: u64,
    pub projects_without: u64,
    pub refused_totals: std::collections::BTreeMap<WorkspaceLinkRefusalReason, u64>,
    pub refused: Vec<(WorkspaceLinkRefusalReason, String, String, u64)>,
    pub without_links: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_reason: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceLinkRefusalReason {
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

/// One of the first twenty package skips, sorted by path; detail is at most 200 characters.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageProjectSkip {
    pub path: String,
    pub reason: PackageProjectSkipReason,
    pub detail: String,
}

/// The authored phase's completed outcome, in the persisted package result.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PackageProjectsAuthored {
    Documents,
    Empty,
    Invalid,
}

/// Closed package skip vocabulary; malformed persisted values are corrupt state.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PackageProjectSkipReason {
    Config,
    Reference,
    Preset,
    Identity,
    Limit,
    Failed,
}

/// A TypeScript run that covers under this share of the checkout's admitted JavaScript and
/// TypeScript sources warns (#1511). A project's own config may leave tests, fixtures and
/// scripts out, so a healthy project can cover well under all of them; the configurations
/// this catches, such as one that lists only entry files, a referenced project TypeScript
/// could not load, or sources outside every project, cover a few percent.
pub const LOW_COVERAGE_PERCENT: u64 = 25;

impl Coverage {
    /// The coverage an import report shows for `languages` (#1511): documents with evidence
    /// (`complete` or `partial`) among the requested ones (those and the `failed` and
    /// `omitted` ones). The report counts each document's settled assignment, so a delta's
    /// inherited documents count as the base left them, covered or excluded. `None` when the
    /// report has no such rows.
    pub fn from_report(
        report: &serde_json::Value,
        languages: &[&str],
        config: &str,
    ) -> Option<Self> {
        let rows = report.get("languages")?.as_array()?;
        let count = |row: &serde_json::Value, key: &str| {
            row.get(key)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        };
        let (mut documents, mut sources, mut uncertain_uses) = (0_u64, 0_u64, 0_u64);
        let mut seen = false;
        for row in rows {
            if !row
                .get("language")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|language| languages.contains(&language))
            {
                continue;
            }
            seen = true;
            let evidence = count(row, "complete") + count(row, "partial");
            documents += evidence;
            uncertain_uses += count(row, "uncertainUses");
            sources += evidence + count(row, "failed") + count(row, "omitted");
        }
        seen.then(|| Self {
            uncertain_uses,
            ..Self::of(documents, sources, config)
        })
    }

    /// The coverage of `documents` among `sources`, warning when it is low. `config` names
    /// the project configs the run used.
    pub fn of(documents: u64, sources: u64, config: &str) -> Self {
        let warning = (sources > 0 && documents.saturating_mul(100) < sources.saturating_mul(LOW_COVERAGE_PERCENT))
            .then(|| {
                format!(
                    "low coverage: the run's documents cover {documents} of the checkout's {sources} admitted JavaScript and TypeScript sources, under {LOW_COVERAGE_PERCENT}%; the project config was {config}. A config that lists only some files, a referenced project TypeScript could not load, or sources outside every project leave files without semantic evidence"
                )
            });
        Self {
            documents,
            sources,
            uncertain_uses: 0,
            warning,
        }
    }
}

/// How a run treated the nested Cargo workspace roots of its revision (#1636), in `run.json`.
/// A delta compares its own keys with its base run's to decide what it inherits.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NestedRoots {
    /// The content key of the documents outside every planned nested root: the root
    /// workspace's own.
    pub root_key: String,
    /// Whether the root workspace's documents came from this run's emission (`false` when a
    /// delta inherited them all).
    pub root_emitted: bool,
    /// Each planned root, in path order.
    pub roots: Vec<NestedRoot>,
    /// Each nested root that was not planned, with why, in path order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<NestedSkipped>,
}

/// One planned nested root of a run (#1636).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NestedRoot {
    /// Its directory.
    pub path: String,
    /// The SHA-256 of what its analysis reads: its captured files, the toolchain and the
    /// producer's settings.
    pub key: String,
    /// `emitted` (by `via`), `inherited` (a delta kept the base's disposition) or `failed`.
    pub outcome: String,
    /// How an emitted root was produced: `cache`, `session` or `oneShot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// The documents its emission covered.
    pub documents: u64,
    /// Why it failed: a typed code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The packages whose build script this root's resident session ran without recording its
    /// output (#1651), as the run record's own `buildScriptsWithoutOutput` names them for the
    /// checkout root's server. `None` when no session was used or every script recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_scripts_without_output: Option<Vec<String>>,
    /// `incomplete` when that session's scan could not finish (#1651), as the run record's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_scripts_scan: Option<String>,
}

/// A nested root a run did not plan (#1636): `refused` (it overlaps another root, #1569),
/// `capped` (past the per-revision count) or `planFailed (<typed line>)`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NestedSkipped {
    pub path: String,
    pub reason: String,
}
/// Documents a scip-java artifact named under build output directories that Trellis dropped
/// before admission (#1510): generated sources the checkout's inventory never holds, such as
/// annotation-processor output under Gradle's `build/` or Maven's `target/`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildOutputOmission {
    /// How many documents were dropped.
    pub documents: u64,
    /// The build output directory names that were matched, in the order they were checked.
    pub directories: Vec<String>,
}
