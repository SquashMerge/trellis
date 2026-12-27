//! The closed batch descriptor and page grammar, the header-binding predicate and the
//! incremental source-manifest hash.
//!
//! Parsing is serde only and never admits: native rejoin re-parses stored `descriptor_bytes`
//! through the same type. Admission is the separate `check_*` family, run in wire-format order.
//! The checks here need only the bytes, the limits, the captured revision, the checked-in
//! producer pin (`crate::producer_pin`) and the producer profile table
//! (`crate::producer_profiles`). The ones that apply the generation-origin rule or consult the
//! filesystem (`check_origin`, `check_paths`) are in `semantic_batch::descriptor`.
pub use crate::semantic_batch::origin::GenerationOrigin;
use crate::{
    native_ids::canonical_into,
    native_records as native,
    producer_pin::{PinnedProducer, pinned_producer, pinned_producer_reporting_version},
    scip_raw::{self, Completion, ScipCaptureError},
    scip_vocab::{admission, hexhash, order, path},
    semantic_batch::limits::BatchLimits,
};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

type Result<T> = std::result::Result<T, ScipCaptureError>;

pub const FORMAT_VERSION: u8 = 1;
/// The one kind of descriptor extension, and its format version (#1690 B1): rust-analyzer's
/// expansion sidecar, as `crate::expansions` reads it.
pub const EXPANSIONS_KIND: &str = "rustAnalyzerExpansions";
pub const EXPANSIONS_FORMAT: u64 = 1;

/// A key that must be present even when its value is `null`.
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdentityKind {
    #[serde(rename = "executable")]
    Executable,
    #[serde(rename = "generatorSource")]
    GeneratorSource,
}

impl IdentityKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Executable => "executable",
            Self::GeneratorSource => "generatorSource",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DescriptorProducer {
    pub name: String,
    pub version: String,
    pub identity_kind: IdentityKind,
    pub executable_hash: String,
    pub position_encoding: u8,
    pub languages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DescriptorSourceSet {
    pub id: String,
    pub root_id: String,
    pub languages: Vec<String>,
    pub dependencies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DescriptorComponents {
    pub toolchain_hash: String,
    pub config_hash: String,
    pub dependency_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DescriptorMetadata {
    pub protocol_version: i32,
    pub project_root: String,
    pub text_document_encoding: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Totals {
    pub source_documents: u64,
    pub covered_documents: u64,
    pub excluded_documents: u64,
    /// Coverage rows that inherit their base disposition; zero unless the batch is a delta
    /// (#1416).
    pub inherited_documents: u64,
    pub page_bytes: u64,
    pub artifact_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PageKind {
    Source,
    Coverage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PageEntry {
    pub kind: PageKind,
    pub ordinal: u32,
    pub relative_path: String,
    pub byte_length: u64,
    pub sha256: String,
    pub row_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ArtifactEntry {
    pub ordinal: u32,
    pub relative_path: String,
    pub byte_length: u64,
    pub sha256: String,
    /// The languages the artifact covers, in contract order (#22).
    pub languages: Vec<String>,
}

/// A sidecar paired with one artifact (#1690 B1): rust-analyzer's expansion sidecar, the only
/// kind. `artifacts` stays SCIP-only, with at most one extension per artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ExtensionEntry {
    pub artifact_ordinal: u32,
    pub kind: String,
    pub version: u64,
    pub relative_path: String,
    pub byte_length: u64,
    pub sha256: String,
}

impl ArtifactEntry {
    /// The canonical JSON array stored as `languages`.
    pub fn languages_json(&self) -> String {
        serde_json::to_string(&self.languages).expect("a string array serializes")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Descriptor {
    pub format_version: u8,
    pub trust_origin: String,
    pub profile_id: String,
    pub decoder_version: String,
    pub producer: DescriptorProducer,
    pub source_set: DescriptorSourceSet,
    pub source_revision: String,
    pub source_manifest_hash: String,
    pub components: DescriptorComponents,
    pub metadata: DescriptorMetadata,
    pub completion: Completion,
    pub totals: Totals,
    pub pages: Vec<PageEntry>,
    pub artifacts: Vec<ArtifactEntry>,
    /// Provenance of a batch Trellis wrote itself (#21). Required on every descriptor; `null`
    /// means an external batch.
    #[serde(deserialize_with = "nullable")]
    pub generation: Option<Generation>,
    /// The full base batch a delta batch inherits from (#1416). Required on every descriptor;
    /// `null` means a full batch.
    #[serde(deserialize_with = "nullable")]
    pub delta: Option<DeltaBase>,
    /// The sidecars paired with artifacts (#1690 B1). Optional: an absent field means none, so
    /// every descriptor written before it stays valid and imports as it did (format 1; the
    /// supervisor's decision of 2026-12-17). Present, it names at least one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<ExtensionEntry>>,
}

/// The base a delta batch names: one full batch of the same producer (#1416).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DeltaBase {
    pub base_descriptor_sha256: String,
    pub base_source_revision: String,
}

/// The origin of an import as the worker sees it: external, or one of the generated origins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportOrigin {
    External,
    TrellisRun,
    OwnerPickup,
}

impl From<GenerationOrigin> for ImportOrigin {
    fn from(origin: GenerationOrigin) -> Self {
        match origin {
            GenerationOrigin::TrellisRun => Self::TrellisRun,
            GenerationOrigin::OwnerPickup => Self::OwnerPickup,
        }
    }
}

/// The trust profile a run used, as recorded in `generation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GenerationTrust {
    Restricted,
    Trusted,
}

/// A descriptor component the generation provenance names as observed or asserted.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GenerationComponent {
    Source,
    Config,
    DependencyManifests,
    ProducerVersion,
    ProducerExecutable,
    Runtime,
    ExternalInputs,
}

impl GenerationComponent {
    pub const ALL: [Self; 7] = [
        Self::Source,
        Self::Config,
        Self::DependencyManifests,
        Self::ProducerVersion,
        Self::ProducerExecutable,
        Self::Runtime,
        Self::ExternalInputs,
    ];
}

/// One runtime executable whose hash Trellis observed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerationRuntime {
    pub name: String,
    pub sha256: String,
}

/// Why an automatic rust-analyzer run that was to use the resident server published its batch
/// command's output instead (#1840). The batch command records nothing for macro expansions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResidentFallback {
    /// Trellis stopped the server at its memory bound.
    MemoryLimit,
    /// The server did not start, or was not ready in time.
    StartFailed,
    /// The server started, but the use failed.
    UseFailed,
    /// A failed server may not start again yet.
    Backoff,
    /// The battery or load gate held the start back.
    Gated,
    /// No driver is installed, or the installed one is not qualified.
    NoDriver,
    /// Another use held the server, or it was closing.
    Unavailable,
}

impl ResidentFallback {
    /// The `reason` of the `residentFallback` state in `semanticStatus`.
    pub fn reason(self) -> String {
        let cause = match self {
            Self::MemoryLimit => "stopped (memory limit)",
            Self::StartFailed => "did not start",
            Self::UseFailed => "failed during the run",
            Self::Backoff => "was waiting to restart after a failure",
            Self::Gated => "was held back (battery or load)",
            Self::NoDriver => "has no usable driver",
            Self::Unavailable => "was not available",
        };
        format!(
            "calls and references written by macros may be missing: \
             rust-analyzer's resident server {cause}"
        )
    }
}

/// The closed `generation` object. Every key but `residentFallback` and `singleProject` is
/// required; `trustProfile` may be null.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Generation {
    pub origin: GenerationOrigin,
    pub generation_id: String,
    #[serde(deserialize_with = "nullable")]
    pub trust_profile: Option<GenerationTrust>,
    pub runtime: Vec<GenerationRuntime>,
    pub observed: Vec<GenerationComponent>,
    pub asserted: Vec<GenerationComponent>,
    /// Set only on a run that fell back from the resident rust-analyzer server (#1840).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub resident_fallback: Option<ResidentFallback>,
    /// Set by a scip-typescript run whose project has no references (#1979): the names
    /// scip-typescript made up agree between its documents. Left out by any other batch: a
    /// written `false` is refused.
    #[serde(
        default,
        skip_serializing_if = "std::ops::Not::not",
        deserialize_with = "only_true"
    )]
    pub single_project: bool,
}

/// The value of an optional key that is present: `null` is refused, not read as absent.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// The value of a flag that is written only when it is set.
fn only_true<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<bool, D::Error> {
    if bool::deserialize(deserializer)? {
        return Ok(true);
    }
    Err(serde::de::Error::custom(
        "a flag that is not set is left out",
    ))
}

impl Generation {
    /// Whether the batch's producer version is the one its executable reported (#1126): a
    /// Trellis run whose executable Trellis verified against the pinned hash before running
    /// it. A pickup, an external batch and a run verified another way record the pin's text.
    pub fn records_reported_version(&self) -> bool {
        self.origin == GenerationOrigin::TrellisRun
            && self
                .observed
                .contains(&GenerationComponent::ProducerExecutable)
    }
}

impl Descriptor {
    /// Whether the batch says it comes from one TypeScript project (#1979).
    pub fn single_project(&self) -> bool {
        self.generation
            .as_ref()
            .is_some_and(|generation| generation.single_project)
    }

    /// Serde-only parse of the closed grammar. No admission rule is applied.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        serde_json::from_slice(bytes).map_err(|_| admission("closed descriptor"))
    }

    /// Check 1: size, digest, then the closed grammar, format version and decoder version.
    pub fn parse_admitted(
        bytes: &[u8],
        expected_sha256: &str,
        limits: &BatchLimits,
    ) -> Result<Self> {
        if bytes.len() as u64 > limits.descriptor_bytes {
            return Err(ScipCaptureError::LimitExceeded("descriptor bytes".into()));
        }
        if !hexhash(expected_sha256) || scip_raw::sha(bytes) != expected_sha256 {
            return Err(admission("descriptor digest"));
        }
        let descriptor = Self::parse(bytes)?;
        if descriptor.format_version != FORMAT_VERSION {
            return Err(admission("descriptor format version"));
        }
        if descriptor.decoder_version != scip_raw::DECODER_VERSION {
            return Err(admission("descriptor decoder version"));
        }
        Ok(descriptor)
    }

    /// Check 2: the declared producer must equal the checked-in pin exactly. The one field a
    /// batch may record for itself is the version of a run on a hash-verified executable
    /// (`Generation::records_reported_version`): the pin's hash for the host target is the
    /// exact check there, and the returned producer carries the recorded version.
    pub fn check_producer(&self) -> Result<PinnedProducer> {
        let reported = self
            .generation
            .as_ref()
            .is_some_and(Generation::records_reported_version);
        let check = if reported {
            pinned_producer_reporting_version
        } else {
            pinned_producer
        };
        check(&self.trust_origin, &self.profile_id, &self.producer)
    }

    /// The admitted run's controlled context policy, or full captured context.
    /// Supplied batches, pickups and the synthetic stand-in cannot narrow input dependencies.
    pub fn context_profile(&self) -> Result<Option<crate::producer_profiles::Row>> {
        use crate::producer_profiles::{self as profiles, ProducerName, TrustProfile};
        let Some(generation) = self.generation.as_ref() else {
            return Ok(None);
        };
        if generation.origin == GenerationOrigin::OwnerPickup {
            if generation.trust_profile.is_some() {
                return Err(admission("generation trust profile"));
            }
            if generation.resident_fallback.is_some() {
                return Err(admission("generation resident fallback"));
            }
            if generation.single_project {
                return Err(admission("generation single project"));
            }
            return Ok(None);
        }
        let trust = match generation.trust_profile {
            Some(GenerationTrust::Restricted) => TrustProfile::Restricted,
            Some(GenerationTrust::Trusted) => TrustProfile::Trusted,
            None => return Err(admission("generation trust profile")),
        };
        let pinned = self.check_producer()?;
        if pinned.name == profiles::STUB_NAME {
            return Ok(None);
        }
        let producer =
            ProducerName::parse(&pinned.name).ok_or_else(|| admission("producer profile pin"))?;
        profiles::row(profiles::Target::Real(producer), trust)
            .map(Some)
            .map_err(|_| admission("generation trust profile"))
    }

    /// The project-root spellings a stored batch may bind to on store reuse. Every spelling
    /// admission accepts for the descriptor's origin is accepted here.
    pub fn reuse_project_roots(&self, workspace_uri: &str, root_key: &str) -> Vec<String> {
        let workspace_spellings = || vec![workspace_uri.to_owned(), format!("{workspace_uri}/")];
        match &self.generation {
            None => vec![workspace_uri.to_owned()],
            Some(generation) => match generation.origin {
                GenerationOrigin::OwnerPickup => workspace_spellings(),
                // A run in the checkout (#1528) binds to the workspace; any other to its own
                // controlled worktree.
                GenerationOrigin::TrellisRun => {
                    let mut roots = workspace_spellings();
                    let retained = &self.metadata.project_root;
                    let bare = retained.strip_suffix('/').unwrap_or(retained);
                    let suffix = format!(
                        "/producers/{root_key}/runs/{}/worktree",
                        generation.generation_id
                    );
                    if bare.starts_with("file:///") && bare.ends_with(&suffix) {
                        roots.push(retained.clone());
                    }
                    roots
                }
            },
        }
    }

    /// Check 3: the header must name the retained captured revision.
    pub fn bind_header(
        &self,
        project_roots: &[String],
        source_set: &native::SourceSet,
        revision: &native::Revision,
    ) -> Result<()> {
        let hashes = [
            &self.components.toolchain_hash,
            &self.components.config_hash,
            &self.components.dependency_hash,
        ];
        if source_set.id != revision.source_set_id
            || self.source_set.id != source_set.id
            || self.source_set.root_id != source_set.root_id
            || self.source_set.languages != source_set.languages
            || self.source_set.dependencies != source_set.dependencies
            || self.source_revision != revision.id
            || self.components.toolchain_hash != revision.toolchain_hash
            || self.components.config_hash != revision.config_hash
            || self.components.dependency_hash != revision.dependency_hash
            || !hashes.iter().all(|hash| hexhash(hash))
        {
            return Err(admission("native revision components"));
        }
        if !project_roots.contains(&self.metadata.project_root)
            || self.metadata.protocol_version != 0
            || self.metadata.text_document_encoding != 1
        {
            return Err(admission("metadata binding"));
        }
        if !hexhash(&self.source_manifest_hash) {
            return Err(admission("source manifest hash"));
        }
        Ok(())
    }

    /// Check 4: page entries and totals.
    pub fn check_pages(&self, limits: &BatchLimits) -> Result<()> {
        if self.pages.len() as u64 > limits.pages {
            return Err(ScipCaptureError::LimitExceeded("pages".into()));
        }
        let first_coverage = self
            .pages
            .iter()
            .position(|page| page.kind == PageKind::Coverage)
            .unwrap_or(self.pages.len());
        if self.pages[first_coverage..]
            .iter()
            .any(|page| page.kind == PageKind::Source)
        {
            return Err(admission("page order"));
        }
        if first_coverage == 0 || first_coverage == self.pages.len() {
            return Err(admission("page ordinals"));
        }
        let (mut page_bytes, mut source_rows, mut coverage_rows) = (0u64, 0u64, 0u64);
        for (index, page) in self.pages.iter().enumerate() {
            let expected = if page.kind == PageKind::Source {
                index
            } else {
                index - first_coverage
            };
            if usize::try_from(page.ordinal) != Ok(expected) {
                return Err(admission("page ordinals"));
            }
            if page.byte_length > limits.page_bytes {
                return Err(ScipCaptureError::LimitExceeded("page bytes".into()));
            }
            if page.row_count > limits.page_rows {
                return Err(ScipCaptureError::LimitExceeded("page rows".into()));
            }
            if page.row_count == 0 {
                return Err(admission("page rows"));
            }
            if !hexhash(&page.sha256) {
                return Err(admission("page digest"));
            }
            page_bytes = page_bytes
                .checked_add(page.byte_length)
                .ok_or_else(|| admission("page totals"))?;
            let rows = if page.kind == PageKind::Source {
                &mut source_rows
            } else {
                &mut coverage_rows
            };
            *rows += page.row_count;
        }
        if page_bytes > limits.total_page_bytes {
            return Err(ScipCaptureError::LimitExceeded("total page bytes".into()));
        }
        if self.totals.source_documents > limits.source_documents {
            return Err(ScipCaptureError::LimitExceeded("source documents".into()));
        }
        if page_bytes != self.totals.page_bytes
            || source_rows != self.totals.source_documents
            || self
                .totals
                .covered_documents
                .checked_add(self.totals.excluded_documents)
                .and_then(|rows| rows.checked_add(self.totals.inherited_documents))
                != Some(coverage_rows)
        {
            return Err(admission("page totals"));
        }
        if (self.completion == Completion::Complete) != (self.totals.excluded_documents == 0) {
            return Err(admission("coverage completion"));
        }
        self.check_delta()
    }

    /// The delta key's shape (#1416): a full batch inherits nothing; a delta names a well-formed
    /// base and is written by a Trellis run. The base itself is checked against the index.
    pub fn check_delta(&self) -> Result<()> {
        match &self.delta {
            None if self.totals.inherited_documents != 0 => Err(admission("delta base")),
            None => Ok(()),
            Some(base) => {
                let run = self
                    .generation
                    .as_ref()
                    .is_some_and(|generation| generation.origin == GenerationOrigin::TrellisRun);
                if !run
                    || !hexhash(&base.base_descriptor_sha256)
                    || base.base_source_revision.is_empty()
                {
                    return Err(admission("delta base"));
                }
                Ok(())
            }
        }
    }

    /// The extension paired with artifact `ordinal`, when there is one.
    pub fn extension(&self, ordinal: u32) -> Option<&ExtensionEntry> {
        self.extensions
            .iter()
            .flatten()
            .find(|extension| extension.artifact_ordinal == ordinal)
    }

    /// Check 5a (#1690 B1): each extension names an artifact of this batch, at most one per
    /// artifact, of the one known kind and version, within the extension bound, with its own
    /// path. Only a batch a Trellis run wrote carries extensions.
    pub fn check_extensions(&self, limits: &BatchLimits) -> Result<()> {
        let Some(extensions) = &self.extensions else {
            return Ok(());
        };
        let run = self
            .generation
            .as_ref()
            .is_some_and(|generation| generation.origin == GenerationOrigin::TrellisRun);
        if extensions.is_empty() || !run {
            return Err(admission("extensions"));
        }
        let (mut ordinals, mut paths) = (BTreeSet::new(), BTreeSet::new());
        let named: BTreeSet<&str> = self
            .artifacts
            .iter()
            .map(|artifact| artifact.relative_path.as_str())
            .chain(self.pages.iter().map(|page| page.relative_path.as_str()))
            .collect();
        for extension in extensions {
            if (extension.artifact_ordinal as usize) >= self.artifacts.len()
                || !ordinals.insert(extension.artifact_ordinal)
            {
                return Err(admission("extension artifact"));
            }
            if extension.kind != EXPANSIONS_KIND || extension.version != EXPANSIONS_FORMAT {
                return Err(admission("extension kind"));
            }
            if extension.byte_length > limits.extension_bytes {
                return Err(ScipCaptureError::LimitExceeded("extension bytes".into()));
            }
            if !hexhash(&extension.sha256)
                || named.contains(extension.relative_path.as_str())
                || !paths.insert(extension.relative_path.as_str())
            {
                return Err(admission("extension entry"));
            }
        }
        Ok(())
    }

    /// Check 5: artifact entries and totals.
    pub fn check_artifacts(&self, limits: &BatchLimits) -> Result<()> {
        if self.artifacts.len() as u64 > limits.artifacts {
            return Err(ScipCaptureError::LimitExceeded("artifacts".into()));
        }
        if self.artifacts.is_empty() {
            return Err(admission("artifact count"));
        }
        let (mut total, mut digests, mut paths) = (0u64, BTreeSet::new(), BTreeSet::new());
        for (index, artifact) in self.artifacts.iter().enumerate() {
            if usize::try_from(artifact.ordinal) != Ok(index) {
                return Err(admission("artifact ordinals"));
            }
            let ordered = artifact
                .languages
                .windows(2)
                .all(|pair| order(&pair[0]) < order(&pair[1]));
            if artifact.languages.is_empty()
                || !ordered
                || !artifact
                    .languages
                    .iter()
                    .all(|language| self.producer.languages.contains(language))
            {
                return Err(admission("artifact language"));
            }
            if artifact.byte_length > limits.artifact_bytes {
                return Err(ScipCaptureError::LimitExceeded("artifact bytes".into()));
            }
            if !hexhash(&artifact.sha256) {
                return Err(admission("artifact digest"));
            }
            if !digests.insert(artifact.sha256.as_str())
                || !paths.insert(artifact.relative_path.as_str())
            {
                return Err(admission("duplicate artifact"));
            }
            total = total
                .checked_add(artifact.byte_length)
                .ok_or_else(|| admission("artifact totals"))?;
        }
        if total > limits.total_artifact_bytes {
            return Err(ScipCaptureError::LimitExceeded(
                "total artifact bytes".into(),
            ));
        }
        if total != self.totals.artifact_bytes {
            return Err(admission("artifact totals"));
        }
        Ok(())
    }
}

/// One page file: the header is checked against its descriptor entry, then the rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Page<R> {
    pub format_version: u8,
    pub kind: PageKind,
    pub ordinal: u32,
    pub rows: Vec<R>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SourceRow {
    pub byte_length: u64,
    pub content_hash: String,
    pub language: String,
    pub relative_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExclusionReason {
    NotRequested,
    Unsupported,
    Failed,
}

impl ExclusionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRequested => "notRequested",
            Self::Unsupported => "unsupported",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CoverageRow {
    #[serde(deserialize_with = "nullable")]
    pub artifact: Option<u32>,
    #[serde(deserialize_with = "nullable")]
    pub exclusion: Option<ExclusionReason>,
    /// The document keeps its base batch's disposition (#1416); only a delta has such rows.
    pub inherited: bool,
    pub language: String,
    pub relative_path: String,
}

/// What a coverage row says about its document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    Covered {
        artifact: u32,
    },
    Excluded(ExclusionReason),
    /// The delta's base disposition applies (#1416).
    Inherited,
}

impl CoverageRow {
    /// Exactly one of `artifact`, `exclusion` and `inherited` is set.
    pub fn disposition(&self) -> Result<Disposition> {
        match (self.artifact, self.exclusion, self.inherited) {
            (Some(artifact), None, false) => Ok(Disposition::Covered { artifact }),
            (None, Some(reason), false) => Ok(Disposition::Excluded(reason)),
            (None, None, true) => Ok(Disposition::Inherited),
            _ => Err(admission("coverage disposition")),
        }
    }
}

impl SourceRow {
    /// Shape of one source row against the source set it must belong to.
    pub fn check(&self, languages: &[String]) -> Result<()> {
        if !languages.contains(&self.language)
            || !hexhash(&self.content_hash)
            || !path(&self.relative_path)
        {
            return Err(admission("source row"));
        }
        Ok(())
    }
}

/// Verifies a page file read whole against its descriptor entry.
pub fn check_page_bytes(entry: &PageEntry, bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 != entry.byte_length {
        return Err(admission("page length"));
    }
    if scip_raw::sha(bytes) != entry.sha256 {
        return Err(admission("page digest"));
    }
    Ok(())
}

/// Serde-only parse of a page whose bytes already passed `check_page_bytes`.
pub fn parse_page<R: DeserializeOwned>(bytes: &[u8]) -> Result<Page<R>> {
    serde_json::from_slice(bytes).map_err(|_| admission("closed page"))
}

impl<R> Page<R> {
    /// The internal header must equal the descriptor entry, and the row count must match.
    pub fn check_entry(&self, entry: &PageEntry) -> Result<()> {
        if self.format_version != FORMAT_VERSION
            || self.kind != entry.kind
            || self.ordinal != entry.ordinal
        {
            return Err(admission("reordered page"));
        }
        if self.rows.len() as u64 != entry.row_count {
            return Err(admission("page rows"));
        }
        Ok(())
    }
}

/// Strictly increasing `(order(language), path bytes)` across every page of one kind.
pub struct RowOrder {
    previous: Option<(usize, Vec<u8>)>,
    duplicate: &'static str,
    unsorted: &'static str,
}

impl RowOrder {
    pub fn source() -> Self {
        Self::new("duplicate source path", "unsorted source rows")
    }

    pub fn coverage() -> Self {
        Self::new("duplicate coverage row", "unsorted coverage rows")
    }

    fn new(duplicate: &'static str, unsorted: &'static str) -> Self {
        Self {
            previous: None,
            duplicate,
            unsorted,
        }
    }

    pub fn push(&mut self, language: &str, relative_path: &str) -> Result<()> {
        let key = (order(language), relative_path.as_bytes().to_vec());
        if key.0 == usize::MAX {
            return Err(admission("invalid document list"));
        }
        match self.previous.as_ref().map(|previous| previous.cmp(&key)) {
            Some(std::cmp::Ordering::Equal) => return Err(admission(self.duplicate)),
            Some(std::cmp::Ordering::Greater) => return Err(admission(self.unsorted)),
            _ => {}
        }
        self.previous = Some(key);
        Ok(())
    }
}

/// The ordinal of the artifact that carries a document's basis (§4.4 e). A covered document
/// uses its assigned artifact. An excluded one uses the lowest-ordinal artifact that covers its
/// language, or artifact 0 when none matches. Staged joins and native rejoin both call this.
pub fn basis_artifact_ordinal(
    artifacts: &[ArtifactEntry],
    language: &str,
    assigned: Option<u32>,
) -> u32 {
    assigned
        .or_else(|| {
            artifacts
                .iter()
                .filter(|artifact| artifact.languages.iter().any(|l| l == language))
                .map(|artifact| artifact.ordinal)
                .min()
        })
        .unwrap_or(0)
}

/// Hashes the canonical array of `{document, contentHash}` rows without holding the array.
pub struct SourceManifestHasher {
    source_set_id: String,
    hasher: Sha256,
    first: bool,
}

impl SourceManifestHasher {
    pub fn new(source_set_id: &str) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(b"[");
        Self {
            source_set_id: source_set_id.to_owned(),
            hasher,
            first: true,
        }
    }

    pub fn push(&mut self, language: &str, relative_path: &str, content_hash: &str) {
        if !std::mem::take(&mut self.first) {
            self.hasher.update(b",");
        }
        let row = json!({
            "document": {"sourceSetId": self.source_set_id, "language": language, "path": relative_path},
            "contentHash": content_hash,
        });
        canonical_into(&row, &mut |bytes| self.hasher.update(bytes));
    }

    pub fn finish(mut self) -> String {
        self.hasher.update(b"]");
        hex::encode(self.hasher.finalize())
    }
}

/// The source manifest of one producer's languages (contract-v1 freshness rule 2 as amended,
/// owner ruling 2026-11-25, #1327): the canonical `{document, contentHash}` rows of the documents
/// whose language the producer analyzes, pushed in canonical order. Freshness compares it
/// between the captured and the destination revision, in place of the source-set-wide manifest
/// and the captured revision identity, so a change confined to other languages leaves the
/// producer's evidence `fresh`.
pub struct ProducerManifestHasher {
    languages: Vec<&'static str>,
    manifest: SourceManifestHasher,
}

impl ProducerManifestHasher {
    pub fn new(source_set_id: &str, languages: &[crate::semantic_records::Language]) -> Self {
        Self {
            languages: languages.iter().map(|language| language.as_str()).collect(),
            manifest: SourceManifestHasher::new(source_set_id),
        }
    }

    /// Adds a document of the revision; one of another language is left out.
    pub fn push(&mut self, language: &str, relative_path: &str, content_hash: &str) {
        if self.languages.contains(&language) {
            self.manifest.push(language, relative_path, content_hash);
        }
    }

    pub fn finish(self) -> String {
        self.manifest.finish()
    }

    /// The producer manifest of `documents`, given in canonical order.
    pub fn of<'a>(
        source_set_id: &str,
        languages: &[crate::semantic_records::Language],
        documents: impl IntoIterator<Item = &'a crate::native_records::Document>,
    ) -> String {
        let mut manifest = Self::new(source_set_id, languages);
        for document in documents {
            manifest.push(
                &document.key.language,
                &document.key.path,
                &document.content_hash,
            );
        }
        manifest.finish()
    }
}
