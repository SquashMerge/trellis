//! The plan/driver contract for TypeScript workspace package projects (#1873).
//! Table and report validation belongs to their consumers. V1 stays frozen;
//! workspace links (#1978) have separate v2 wire shapes.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const MAX_REPORTED_SKIPS: usize = 20;
pub(crate) const MAX_SKIP_DETAIL_CHARS: usize = 200;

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
