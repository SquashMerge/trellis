//! #1376 part 2: the revision a proposed change would make, as an overlay of the pinned head,
//! built in memory and thrown away.
//!
//! The head's Read A and Read B give every document, manifest and semantic row. The patch's
//! source files are measured by the native extractor on their proposed bytes, its captured
//! manifests are replaced, and the core is computed from the result as for any revision.
//! Nothing is written to disk or to the index.
//!
//! Semantic evidence follows contract-v1 freshness conservatively. A changed, added or removed
//! document carries no producer evidence. An unchanged document keeps a binding or type
//! relationship only when its target document is unchanged too, and every binding it keeps
//! is `possiblyStale`. An unchanged document that lost a binding stands no higher than
//! `projected`, so a deviation that rested on it is never confirmed fixed or new. Syntax-tier
//! answers are therefore exact, and semantic-tier ones only more conservative.
use super::{ArchitectureCore, ArchitectureInput, ArchitectureProgress};
use crate::architecture_inputs::{
    DocumentFingerprint, DocumentInput, NativeFingerprint, SemanticInputState, SemanticMetadata,
    SemanticOutcome,
};
use crate::model::SourceFile;
use crate::native_records::{ControlRegion, DocumentKey};
use crate::rules::{Config, FileChange, Patch};
#[cfg(test)]
use crate::store::EvidenceResponse;
use crate::store::Store;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// One path of a proposal, as the answer reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProposalFile {
    pub(crate) path: String,
    pub(crate) language: Option<&'static str>,
    pub(crate) change: FileChange,
    /// `source`, `manifest`, `rules` or `ignored`.
    pub(crate) evaluated: &'static str,
}

impl ProposalFile {
    fn json(&self) -> Value {
        json!({"path":self.path,"language":self.language,"change":self.change.as_str(),
            "evaluated":self.evaluated})
    }
}

/// A proposal's core and what it did with each path.
pub(crate) struct ProposedCore {
    pub(crate) core: ArchitectureCore,
    pub(crate) files: Vec<ProposalFile>,
}

/// The answer's `proposal` object: the patch's digest and what was done with each path.
pub(crate) fn proposal_value(digest: &str, files: &[ProposalFile]) -> Value {
    json!({"digest":digest,"files":files.iter().map(ProposalFile::json).collect::<Vec<_>>()})
}

/// The files of a patch that changes nothing a core reads, when it is one: each path is one
/// indexing ignores by its path alone. Its proposal is the head, so no core is built.
pub(crate) fn inert(patch: &Patch) -> Option<Vec<ProposalFile>> {
    check_supported(patch).ok()?;
    let (documents, manifests) = (BTreeMap::new(), BTreeMap::new());
    patch
        .changes()
        .iter()
        .map(
            |change| match classify(change.path, &documents, &manifests) {
                Kind::Ignored => Some(ProposalFile {
                    path: change.path.to_owned(),
                    language: crate::capture_records::language_of_path(std::path::Path::new(
                        change.path,
                    )),
                    change: change.change,
                    evaluated: "ignored",
                }),
                _ => None,
            },
        )
        .collect()
}

/// What a proposal is built from besides the head's input.
pub(crate) struct ProposalInputs<'a> {
    pub(crate) patch: &'a Patch,
    /// The rules file the proposal is evaluated under: the patched one, or the live one.
    pub(crate) config: Option<&'a Config>,
    /// The proposed rules file's bytes when the patch changes it, counted toward
    /// [`crate::rules::PROPOSED_BYTES`].
    pub(crate) rules_bytes: usize,
    /// The checkout's `max_file_bytes`: a larger proposed source is admitted as capture
    /// admits one, as its file module only.
    pub(crate) max_file_bytes: u64,
}

/// The file names of the build manifests the Architecture core reads at the root.
const ROOT_MANIFESTS: [&str; 11] = [
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "pnpm-workspace.yaml",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "tsconfig.json",
    "jsconfig.json",
];
/// The file names of the build manifests it reads below the root.
const NESTED_MANIFESTS: [&str; 6] = [
    "package.json",
    "Cargo.toml",
    "pyproject.toml",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
];

/// What a path is to the overlay.
enum Kind<'a> {
    Rules,
    /// A source indexing would admit, and its document's index at the pin, if any.
    Source(&'static str, Option<usize>),
    /// A build manifest the core reads, and its pinned bytes when the revision captured it.
    /// `Some(None)` is a root manifest the revision records as absent.
    Manifest(Option<Option<&'a [u8]>>),
    Ignored,
}

/// Whether the walk's fixed exclusions admit `path`: no hidden segment, no `.git`,
/// `node_modules`, `.venv` or `.trellis` directory, and no `target`, `dist` or `build`
/// directory outside a Java source layout. Ignore files are not read (a limitation).
fn admitted(path: &str) -> bool {
    let segments: Vec<&str> = path.split('/').collect();
    let directories = &segments[..segments.len() - 1];
    if segments.iter().any(|segment| segment.starts_with('.')) {
        return false;
    }
    directories
        .iter()
        .enumerate()
        .all(|(i, segment)| match *segment {
            "node_modules" => false,
            "target" | "dist" | "build" => directories[..=i].windows(3).any(|w| {
                w[0] == "src" && matches!(w[1], "main" | "test" | "testFixtures") && w[2] == "java"
            }),
            _ => true,
        })
}

fn classify<'a>(
    path: &str,
    documents: &BTreeMap<&str, usize>,
    manifests: &'a BTreeMap<String, Option<Vec<u8>>>,
) -> Kind<'a> {
    if path == crate::rules::RULES_PATH {
        return Kind::Rules;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let root = !path.contains('/');
    if (root && ROOT_MANIFESTS.contains(&name)) || (!root && NESTED_MANIFESTS.contains(&name)) {
        return Kind::Manifest(manifests.get(path).map(|bytes| bytes.as_deref()));
    }
    match crate::capture_records::language_of_path(std::path::Path::new(path)) {
        Some(language) if admitted(path) => Kind::Source(language, documents.get(path).copied()),
        _ => Kind::Ignored,
    }
}

/// The ignore files capture honours in every directory (#586): changing one can change which
/// existing sources indexing admits.
const IGNORE_FILES: [&str; 2] = [".gitignore", ".ignore"];

/// Refuse what v1 does not model before anything is read: a patch that changes an ignore file
/// could drop or admit sources the head has, which the overlay cannot know without the disk.
pub(crate) fn check_supported(patch: &Patch) -> Result<()> {
    for change in patch.changes() {
        let name = change.path.rsplit('/').next().unwrap_or(change.path);
        if IGNORE_FILES.contains(&name) {
            return Err(unsupported(
                "changing an ignore file (.gitignore or .ignore), which can change the sources indexing admits",
            ));
        }
    }
    Ok(())
}

fn unsupported(what: &str) -> anyhow::Error {
    anyhow::anyhow!("invalid_request: proposal_unsupported: {what}")
}

fn utf8(bytes: &[u8], section: usize) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| {
        anyhow::anyhow!(
            "patch_conflict: file section {section} does not apply at the pinned revision"
        )
    })
}

/// Read and compute a proposal in this one admitted read, for tests.
#[cfg(test)]
impl EvidenceResponse {
    pub(crate) fn architecture_proposal_at(
        &self,
        pin: crate::model::IndexPin,
        proposal: ProposalInputs<'_>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<ProposedCore> {
        let input = self.architecture_input(pin, check, &|_| {})?;
        propose(&self.store, input, proposal, check, &|_| {})
    }
}

/// The proposal's core: `input`, the head's documents after Read A and Read B, overlaid with
/// the patch, then computed as any revision's core without metrics.
pub(crate) fn propose(
    store: &Store,
    mut input: ArchitectureInput,
    proposal: ProposalInputs<'_>,
    check: &mut (impl FnMut() -> Result<()> + Send),
    progress: &(dyn Fn(ArchitectureProgress) + Sync),
) -> Result<ProposedCore> {
    let (files, lost) = overlay(&mut input, &proposal, check)?;
    let mut core =
        ArchitectureCore::compute(store, input, proposal.config, false, check, progress)?;
    core.cap_semantic_standing(&lost);
    Ok(ProposedCore { core, files })
}

/// One document the patch proposes, with its native facts.
struct Proposed {
    input: DocumentInput,
    regions: Vec<ControlRegion>,
    fingerprint: DocumentFingerprint,
    gap: Option<&'static str>,
    unparsed: bool,
}

/// Apply the patch to `input`: the proposal's files, and the unchanged documents that lost a
/// semantic binding into a changed one.
fn overlay(
    input: &mut ArchitectureInput,
    proposal: &ProposalInputs<'_>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<(Vec<ProposalFile>, BTreeSet<crate::rules::DocumentPath>)> {
    check_supported(proposal.patch)?;
    let snapshot = &input.snapshot;
    let documents: BTreeMap<&str, usize> = snapshot
        .documents
        .iter()
        .enumerate()
        .map(|(i, doc)| (doc.key.path.as_str(), i))
        .collect();
    let mut manifests: BTreeMap<String, Option<Vec<u8>>> = snapshot
        .manifests
        .iter()
        .map(|manifest| (manifest.path.clone(), manifest.bytes.clone()))
        .collect();
    if let Some(config) = &snapshot.root_tsconfig {
        manifests.insert(config.path.clone(), Some(config.bytes.clone()));
    }
    let source_set_id = snapshot
        .documents
        .first()
        .map(|doc| doc.key.source_set_id.clone())
        .or_else(|| {
            snapshot
                .manifests
                .first()
                .map(|manifest| manifest.source_set_id.clone())
        })
        .context("store_unavailable: proposal source set")?;
    let mut files = Vec::new();
    // Old document index to its replacement, `None` for a removal.
    let mut replaced: BTreeMap<usize, Option<(String, &'static str)>> = BTreeMap::new();
    let mut added: Vec<(String, String, &'static str)> = Vec::new();
    let mut manifest_bytes: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut bytes = proposal.rules_bytes;
    let record = |files: &mut Vec<ProposalFile>, path: &str, change, evaluated| {
        files.push(ProposalFile {
            path: path.to_owned(),
            language: crate::capture_records::language_of_path(std::path::Path::new(path)),
            change,
            evaluated,
        });
    };
    for patch in &proposal.patch.files {
        check()?;
        let section = patch.section;
        let old = patch
            .old
            .as_deref()
            .map(|path| (path, classify(path, &documents, &manifests)));
        let new = patch
            .new
            .as_deref()
            .map(|path| (path, classify(path, &documents, &manifests)));
        // The pinned bytes the hunks apply to, when the overlay can know them.
        let base: Option<Option<&str>> = match &old {
            None => Some(None),
            Some((_, Kind::Source(_, Some(i)))) => {
                Some(Some(snapshot.documents[*i].file.text.as_str()))
            }
            Some((_, Kind::Source(_, None))) | Some((_, Kind::Manifest(Some(None)))) => {
                // Not at the pin: the application reports the conflict.
                return Err(patch.apply(None).err().unwrap_or_else(|| {
                    anyhow::anyhow!("patch_conflict: file section {section} does not apply")
                }));
            }
            Some((_, Kind::Manifest(Some(Some(bytes))))) => Some(Some(utf8(bytes, section)?)),
            _ => None,
        };
        match (old, new) {
            // A modification.
            (Some((path, kind)), Some((new_path, _))) if path == new_path => match kind {
                Kind::Rules => record(&mut files, path, FileChange::Modified, "rules"),
                Kind::Source(language, Some(i)) => {
                    let text = patch.apply(base.flatten())?;
                    bytes = bytes.saturating_add(text.len());
                    replaced.insert(i, Some((text, language)));
                    record(&mut files, path, FileChange::Modified, "source");
                }
                Kind::Manifest(Some(Some(_))) => {
                    let text = patch.apply(base.flatten())?;
                    bytes = bytes.saturating_add(text.len());
                    manifest_bytes.insert(path.to_owned(), text.into_bytes());
                    record(&mut files, path, FileChange::Modified, "manifest");
                }
                _ => record(&mut files, path, FileChange::Modified, "ignored"),
            },
            (old, new) => {
                // A deletion, an addition, or a rename: the deletion of `old` and the addition
                // of `new` with `old`'s bytes patched.
                for (_, kind) in [&old, &new].into_iter().flatten() {
                    match kind {
                        Kind::Manifest(_) => {
                            return Err(unsupported(
                                "adding, deleting or renaming a build manifest",
                            ));
                        }
                        Kind::Rules => {
                            return Err(unsupported("adding, removing or renaming the rules file"));
                        }
                        _ => {}
                    }
                }
                // Every hunk whose preimage Trellis holds is applied, whatever the new path
                // is: a deletion must remove every line, and a rename's hunks must match the
                // old bytes even when the new path is one indexing ignores.
                let applied = match base {
                    Some(base) => Some(patch.apply(base)?),
                    None => None,
                };
                if let Some((path, kind)) = &old {
                    match kind {
                        Kind::Source(_, Some(i)) => {
                            replaced.insert(*i, None);
                            record(&mut files, path, FileChange::Deleted, "source");
                        }
                        _ => record(&mut files, path, FileChange::Deleted, "ignored"),
                    }
                }
                if let Some((path, kind)) = &new {
                    match kind {
                        Kind::Source(_, Some(_)) => {
                            return Err(anyhow::anyhow!(
                                "patch_conflict: file section {section} adds a path that is at the pinned revision"
                            ));
                        }
                        Kind::Source(language, None) => {
                            let Some(text) = applied else {
                                return Err(unsupported(
                                    "renaming a file Trellis does not index into a source",
                                ));
                            };
                            bytes = bytes.saturating_add(text.len());
                            added.push((path.to_string(), text, language));
                            record(&mut files, path, FileChange::Added, "source");
                        }
                        _ => record(&mut files, path, FileChange::Added, "ignored"),
                    }
                }
            }
        }
        ensure!(
            bytes <= crate::rules::PROPOSED_BYTES,
            "invalid_request: proposal: the proposed files are larger than {} bytes",
            crate::rules::PROPOSED_BYTES
        );
    }
    // Measure each proposed source on its own bytes.
    let revision_id = input.fingerprints.native_revision.clone();
    let measure = |path: String,
                   text: String,
                   language: &'static str,
                   check: &mut dyn FnMut() -> Result<()>|
     -> Result<Proposed> {
        check()?;
        // Capture admits a source over `max_file_bytes` as its placeholder (#576).
        let text = if text.len() as u64 > proposal.max_file_bytes {
            crate::skipped_source::placeholder(language, crate::skipped_source::Skip::Oversized)
        } else {
            text
        };
        let file = SourceFile {
            hash: crate::native_records::hash(text.as_bytes()),
            path,
            language: language.to_owned(),
            text,
        };
        let measured =
            crate::native_evidence::extract_proposed(&source_set_id, &revision_id, &file)?;
        let key = DocumentKey {
            source_set_id: source_set_id.clone(),
            language: language.to_owned(),
            path: file.path.clone(),
        };
        let diagnostic = measured.coverage.diagnostic.clone();
        // Read A keeps a source over its per-document bound as its file module (#1321).
        let oversized =
            file.text.len() as u64 > crate::store::ArchitectureByteLimits::READ_A.document;
        let (mut declarations, mut calls, mut regions) = (
            measured.declarations,
            measured.calls,
            measured.control_regions,
        );
        if oversized {
            declarations.retain(|declaration| {
                declaration.kind == "module" && declaration.ancestors.is_empty()
            });
            calls = Vec::new();
            regions = Vec::new();
        }
        let gap = if oversized {
            Some(crate::skipped_source::Skip::Oversized.reason())
        } else {
            crate::syntax_bounds::module_only_reason(diagnostic.as_deref())
        };
        let unparsed = oversized || crate::syntax_bounds::past_parse_work(diagnostic.as_deref());
        let fingerprint = DocumentFingerprint {
            native: NativeFingerprint {
                version_id: format!("proposal:v1:{}", file.hash),
                coverage_requested: measured.coverage.requested,
                coverage_selected: measured.coverage.selected,
                coverage_state: measured.coverage.state.clone(),
                coverage_diagnostic: diagnostic,
            },
            semantic: [0; 32],
            sids: crate::architecture_identity::sid_digest(
                declarations
                    .iter()
                    .map(|declaration| declaration.syntax_id.as_str()),
            ),
            projected: false,
            producer_projections: BTreeMap::new(),
        };
        Ok(Proposed {
            input: DocumentInput {
                key,
                file,
                declarations,
                calls,
                semantic: Default::default(),
            },
            regions,
            fingerprint,
            gap,
            unparsed,
        })
    };
    let mut proposed: BTreeMap<usize, Option<Proposed>> = BTreeMap::new();
    for (i, replacement) in replaced {
        let measured = match replacement {
            Some((text, language)) => {
                let path = input.snapshot.documents[i].key.path.clone();
                Some(measure(path, text, language, &mut *check)?)
            }
            None => None,
        };
        proposed.insert(i, measured);
    }
    let mut additions = Vec::with_capacity(added.len());
    for (path, text, language) in added {
        additions.push(measure(path, text, language, &mut *check)?);
    }
    // The manifests the patch modified.
    for manifest in &mut input.snapshot.manifests {
        if let Some(bytes) = manifest_bytes.remove(&manifest.path) {
            use sha2::{Digest, Sha256};
            manifest.content_hash = Some(hex::encode(Sha256::digest(&bytes)));
            manifest.bytes = Some(bytes);
        }
    }
    if let Some(config) = &mut input.snapshot.root_tsconfig
        && let Some(bytes) = manifest_bytes.remove(&config.path)
    {
        config.bytes = bytes;
    }
    ensure!(
        manifest_bytes.is_empty(),
        "store_unavailable: proposal manifests"
    );
    let touched = !proposed.is_empty()
        || !additions.is_empty()
        || files.iter().any(|file| file.evaluated == "manifest");
    let lost = reassemble(input, proposed, additions, touched, check)?;
    Ok((files, lost))
}

/// Rebuild `input`'s documents in key order with the proposed ones, keep the semantic rows of
/// unchanged documents whose targets are unchanged (relabelled `possiblyStale` when `stale`),
/// and return the unchanged documents that lost a binding.
fn reassemble(
    input: &mut ArchitectureInput,
    mut proposed: BTreeMap<usize, Option<Proposed>>,
    additions: Vec<Proposed>,
    stale: bool,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<BTreeSet<crate::rules::DocumentPath>> {
    let snapshot = &mut input.snapshot;
    let fingerprints = &mut input.fingerprints;
    let counts = &mut input.semantic_counts;
    let old_documents = std::mem::take(&mut snapshot.documents);
    let old_regions = std::mem::take(&mut input.regions);
    let mut regions = old_regions.into_iter();
    // (document, regions, its old index when unchanged)
    let mut next: Vec<(DocumentInput, Vec<ControlRegion>, Option<usize>)> =
        Vec::with_capacity(old_documents.len() + additions.len());
    for (i, document) in old_documents.into_iter().enumerate() {
        check()?;
        let regions = regions.next().unwrap_or_default();
        match proposed.remove(&i) {
            None => next.push((document, regions, Some(i))),
            Some(replacement) => {
                let key = document.key;
                fingerprints.documents.remove(&key);
                fingerprints.semantic_states.remove(&key);
                counts.sources.remove(&key);
                snapshot.evidence_gaps.remove(&key);
                snapshot.unparsed.remove(&key);
                if let Some(replacement) = replacement {
                    next.push(admit(replacement, snapshot, fingerprints, counts));
                }
            }
        }
    }
    for addition in additions {
        next.push(admit(addition, snapshot, fingerprints, counts));
    }
    next.sort_by(|a, b| a.0.key.cmp(&b.0.key));
    ensure!(
        next.windows(2).all(|pair| pair[0].0.key != pair[1].0.key),
        "store_unavailable: proposal documents"
    );
    let mut index: BTreeMap<usize, usize> = BTreeMap::new();
    for (new, (_, _, old)) in next.iter().enumerate() {
        if let Some(old) = old {
            index.insert(*old, new);
        }
    }
    let mut lost = BTreeSet::new();
    let mut relabelled: Relabelled = BTreeMap::new();
    let mut documents = Vec::with_capacity(next.len());
    let mut all_regions = Vec::with_capacity(next.len());
    for (mut document, regions, old) in next {
        check()?;
        if old.is_some() {
            let semantic = &mut document.semantic;
            let before = semantic.anchors.len() + semantic.relationships.len();
            semantic
                .anchors
                .retain_mut(|anchor| match &mut anchor.outcome {
                    SemanticOutcome::Internal(target, _) => match index.get(target) {
                        Some(new) => {
                            *target = *new;
                            true
                        }
                        None => false,
                    },
                    _ => true,
                });
            semantic
                .relationships
                .retain_mut(|relationship| match &mut relationship.target {
                    Some((target, _)) => match index.get(target) {
                        Some(new) => {
                            *target = *new;
                            true
                        }
                        None => false,
                    },
                    None => true,
                });
            semantic.endpoint_documents = semantic
                .endpoint_documents
                .iter()
                .filter_map(|old| index.get(old).copied())
                .collect();
            if semantic.anchors.len() + semantic.relationships.len() != before {
                lost.insert((document.key.language.clone(), document.key.path.clone()));
            }
            if stale {
                for metadata in semantic
                    .anchors
                    .iter_mut()
                    .map(|anchor| &mut anchor.metadata)
                    .chain(
                        semantic
                            .relationships
                            .iter_mut()
                            .map(|relationship| &mut relationship.metadata),
                    )
                {
                    possibly_stale(metadata, &mut relabelled);
                }
            }
        }
        documents.push(document);
        all_regions.push(regions);
    }
    snapshot.documents = documents;
    input.regions = all_regions;
    // The tables describe the documents Read A read; the overlay keeps nothing between builds.
    input.tables = Vec::new();
    Ok(lost)
}

/// Enter a proposed document's fingerprint, semantic state (none), read counts and gaps.
fn admit(
    proposed: Proposed,
    snapshot: &mut crate::architecture_inputs::Snapshot,
    fingerprints: &mut crate::architecture_inputs::ArchitectureFingerprints,
    counts: &mut crate::store::semantic_display::ArchitectureSemanticCounts,
) -> (DocumentInput, Vec<ControlRegion>, Option<usize>) {
    let key = proposed.input.key.clone();
    fingerprints
        .documents
        .insert(key.clone(), proposed.fingerprint);
    fingerprints
        .semantic_states
        .insert(key.clone(), SemanticInputState::default());
    counts.sources.insert(key.clone(), Default::default());
    snapshot.evidence_gaps.remove(&key);
    snapshot.unparsed.remove(&key);
    if let Some(gap) = proposed.gap {
        snapshot.evidence_gaps.insert(key.clone(), gap);
    }
    if proposed.unparsed {
        snapshot.unparsed.insert(key);
    }
    (proposed.input, proposed.regions, None)
}

/// Relabelled copies of shared basis fields, keyed by the original's address; the original is
/// held, so its address is never reused while the copy is.
type Relabelled = BTreeMap<usize, (Arc<BTreeMap<String, Value>>, Arc<BTreeMap<String, Value>>)>;

/// Relabel a kept binding `possiblyStale` (contract-v1 freshness rule 2): the proposal
/// changed an input its producer analyzes. Rows that share one basis's fields share one
/// relabelled copy.
fn possibly_stale(metadata: &mut SemanticMetadata, relabelled: &mut Relabelled) {
    if metadata.get("freshness").as_deref() != Some(&json!("fresh")) {
        return;
    }
    let shared = metadata
        .basis_fields()
        .map(|(_, shared)| shared.clone())
        .filter(|shared| shared.contains_key("freshness"));
    match shared {
        Some(shared) => {
            let (_, copy) = relabelled
                .entry(Arc::as_ptr(&shared) as usize)
                .or_insert_with(|| {
                    let mut fields = (*shared).clone();
                    fields.insert("freshness".into(), json!("possiblyStale"));
                    (shared.clone(), Arc::new(fields))
                });
            metadata.replace_shared(copy.clone());
        }
        None => metadata.insert("freshness".into(), json!("possiblyStale")),
    }
}

#[cfg(test)]
#[path = "proposal_tests.rs"]
mod tests;
