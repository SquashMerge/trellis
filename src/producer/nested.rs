//! Nested Cargo workspace roots (#1636; `docs/local-topology.md` T09 as amended by #1636).
//!
//! A rust-analyzer run loads the checkout's root workspace only. Each proved nested workspace
//! root (#1569) is analysed alone, in a worktree that
//! holds only its own captured files, and its documents are appended to the run's one artifact,
//! so the batch still publishes in one transaction. The output of a root analysed alone is a
//! function of its captured files, the toolchain and the producer's settings: its content key.
//! A delta inherits a root whose key equals the key its base run recorded; any other root is
//! emitted whole, from the per-root output cache, a resident session of its own, or a one-shot
//! run of the batch command.
//!
//! This module plans the roots, keys them, rewrites a root's output into checkout paths and
//! keeps the cache. The run (`run.rs`) runs the producer.

use super::ProducerName;
use super::profiles::{Row, Target};
use super::worktree::{RetainedInputs, SyncSource};
use crate::native_ids::canonical;
use crate::producer_records::NestedSkipped;
use anyhow::{Context, Result, ensure};
use protobuf::Message;
use scip::types;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// The most nested roots one run plans; the rest keep their state, noted `capped`.
pub const MAX_NESTED_ROOTS: usize = 16;
/// The most nested roots of one producer that keep a resident session at once.
pub const MAX_NESTED_SESSIONS: usize = 2;
/// The work units one plan may spend in all: the manifests' proof, then every document's and
/// input's ancestor steps.
pub const PLAN_WORK: usize = 10_000_000;
/// Bumped when what a key covers, or how a root's output is rewritten, changes.
const KEY_VERSION: u32 = 1;

/// [`MAX_NESTED_ROOTS`], or a smaller cap a test-support daemon sets with
/// `TRELLIS_TEST_PRODUCER_NESTED_CAP`.
fn max_roots() -> usize {
    #[cfg(feature = "test-support")]
    if let Some(cap) = std::env::var("TRELLIS_TEST_PRODUCER_NESTED_CAP")
        .ok()
        .and_then(|cap| cap.parse().ok())
    {
        return MAX_NESTED_ROOTS.min(cap);
    }
    MAX_NESTED_ROOTS
}

/// Whether runs of `row` analyse nested Cargo workspace roots: rust-analyzer's, and the test
/// stub's when a test-support daemon has `TRELLIS_TEST_PRODUCER_NESTED=1`.
pub fn applies(row: &Row) -> bool {
    match row.target {
        Target::Real(producer) => producer == ProducerName::RustAnalyzer,
        Target::Stub => {
            cfg!(feature = "test-support")
                && std::env::var("TRELLIS_TEST_PRODUCER_NESTED").as_deref() == Ok("1")
        }
    }
}

/// One planned nested root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Root {
    /// Its directory.
    pub dir: String,
    /// The SHA-256 of everything its analysis reads (see [`plan`]).
    pub key: String,
    /// Its documents of the producer's languages: those under it and under no deeper planned
    /// root, by checkout path.
    pub documents: BTreeSet<String>,
    /// Its resident session's name, which also names its build data and cache entry.
    pub session: String,
}

/// The nested roots of one revision.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Plan {
    pub roots: Vec<Root>,
    pub skipped: Vec<NestedSkipped>,
    /// The key of the documents of the producer's languages that no planned root owns: the
    /// root workspace's.
    pub root_key: String,
    /// The planned roots a `path` entry outside them names: the checkout root's analysis may
    /// load their crates, so it still sees their documents' edits.
    pub named_outside: BTreeSet<String>,
}

impl Plan {
    /// The planned root that owns the checkout path `path`, when one does.
    pub fn owner(&self, path: &str) -> Option<&Root> {
        self.roots
            .iter()
            .filter(|root| under(&root.dir, path))
            .max_by_key(|root| root.dir.len())
    }

    /// Whether the checkout root's analysis never loads the document at `path`: a planned root
    /// owns it, and no `path` entry outside that root names it. Such a document reaches the
    /// root's server only among `others`, for its build-input check.
    pub fn hidden_from_root(&self, path: &str) -> bool {
        self.owner(path)
            .is_some_and(|root| !self.named_outside.contains(&root.dir))
    }

    /// Every document a planned root owns.
    pub fn nested_documents(&self) -> BTreeSet<String> {
        self.roots
            .iter()
            .flat_map(|root| root.documents.iter().cloned())
            .collect()
    }
}

/// Whether the checkout path `path` is under the directory `dir`.
pub fn under(dir: &str, path: &str) -> bool {
    path.strip_prefix(dir)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// The run's salt for every key: what besides a root's own files decides its output.
pub fn salt(
    pin: &crate::scip_admission::PinnedProducer,
    settings_sha256: &str,
    toolchain_hash: &str,
    generated: &[(String, String)],
) -> Value {
    json!({
        "producer": [pin.name, pin.version, pin.executable_hash],
        "settings": settings_sha256,
        "toolchain": toolchain_hash,
        "generated": generated,
    })
}

fn digest(value: &Value) -> String {
    hex::encode(Sha256::digest(canonical(value)))
}

/// Plan the nested roots of the revision `source`. A root is planned when it is proved
/// (#1569) and owns a document of `languages`; at most [`MAX_NESTED_ROOTS`] are, in path order.
/// A root the checkout root's analysis also loads by a `path` dependency still runs: its own
/// analysis supplies its documents. A root's key covers every
/// captured file under its directory (documents of every language, config and dependency
/// inputs) and `salt`. Nothing is executed.
pub fn plan(
    source: &dyn SyncSource,
    producer: &str,
    languages: &[&str],
    salt: &Value,
    limit: usize,
) -> Result<Plan> {
    let inputs = RetainedInputs::read(source)?;
    let mut documents: Vec<(String, String, String)> = Vec::new();
    source.each_entry(&mut |entry, _bytes| {
        documents.push((
            entry.path.to_owned(),
            entry.language.to_owned(),
            entry.content_hash.to_owned(),
        ));
        Ok(())
    })?;
    let mut manifests: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    for file in inputs.config.iter().chain(&inputs.dependencies) {
        if file.path == "Cargo.toml" || file.path.ends_with("/Cargo.toml") {
            let bytes =
                (file.bytes != crate::skipped_config::PLACEHOLDER).then(|| file.bytes.clone());
            manifests.entry(file.path.clone()).or_insert(bytes);
        }
    }
    let manifests: Vec<(String, Option<Vec<u8>>)> = manifests.into_iter().collect();
    let mut work = crate::references::work::Work::new(limit);
    let mut skipped = Vec::new();
    let selected = select(&manifests, &documents, languages, &mut work, &mut skipped).and_then(
        |(planned, named)| {
            let mut plan = assign(
                &planned, &documents, &inputs, languages, &mut work, producer, salt,
            )?;
            plan.named_outside = named;
            Ok(plan)
        },
    );
    let mut plan = match selected {
        Ok(plan) => plan,
        Err(error) => {
            // A bound or an unreadable proof plans nothing: every document stays the root
            // workspace's, as without nested roots, and nothing is walked again.
            skipped = vec![NestedSkipped {
                path: String::new(),
                reason: format!("planFailed ({})", super::run::typed_code(&error).1),
            }];
            Plan::default()
        }
    };
    skipped.sort_by(|a, b| a.path.cmp(&b.path));
    plan.skipped = skipped;
    let outside: Vec<Value> = documents
        .iter()
        .filter(|(path, language, _)| {
            languages.contains(&language.as_str()) && plan.owner(path).is_none()
        })
        .map(|(path, _, hash)| json!([path, hash]))
        .collect();
    plan.root_key = digest(&json!({
        "keyVersion": KEY_VERSION,
        "salt": salt,
        "documents": outside,
    }));
    Ok(plan)
}

/// The planned roots with their documents and keys. Each document of the producer's languages
/// belongs to its deepest planned root, found by its ancestors; a root's key covers every
/// captured file below it. Every ancestor step is charged to `work`; with no planned root
/// nothing is walked.
fn assign(
    planned: &BTreeSet<String>,
    documents: &[(String, String, String)],
    inputs: &RetainedInputs,
    languages: &[&str],
    work: &mut crate::references::work::Work,
    producer: &str,
    salt: &Value,
) -> Result<Plan> {
    let mut plan = Plan::default();
    if planned.is_empty() {
        return Ok(plan);
    }
    let mut owned: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut files: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    let mut root_inputs: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for (path, language, hash) in documents {
        let mut deepest = None;
        for dir in ancestors(path) {
            ensure!(work.charge(1), "bounded_work: nested root planning");
            if planned.contains(dir) {
                deepest.get_or_insert(dir);
                files
                    .entry(dir)
                    .or_default()
                    .push(json!([path, language, hash]));
            }
        }
        if let Some(dir) = deepest.filter(|_| languages.contains(&language.as_str())) {
            owned.entry(dir).or_default().insert(path.clone());
        }
    }
    for file in inputs.config.iter().chain(&inputs.dependencies) {
        for dir in ancestors(&file.path) {
            ensure!(work.charge(1), "bounded_work: nested root planning");
            if planned.contains(dir) {
                root_inputs
                    .entry(dir)
                    .or_default()
                    .push(json!([file.path, file.sha256()]));
            }
        }
    }
    for dir in planned {
        let Some(documents_owned) = owned.remove(dir.as_str()) else {
            continue;
        };
        let key = digest(&json!({
            "keyVersion": KEY_VERSION,
            "salt": salt,
            "root": dir,
            "documents": files.remove(dir.as_str()).unwrap_or_default(),
            "inputs": root_inputs.remove(dir.as_str()).unwrap_or_default(),
        }));
        let name = hex::encode(&Sha256::digest(dir.as_bytes())[..8]);
        plan.roots.push(Root {
            dir: dir.clone(),
            key,
            documents: documents_owned,
            session: super::resident::nested_session(producer, &name),
        });
    }
    Ok(plan)
}

/// The directories above `path`, nearest first, not including the checkout's own.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(path.rsplit_once('/').map(|(dir, _)| dir), |dir| {
        dir.rsplit_once('/').map(|(dir, _)| dir)
    })
}

/// The proved roots to plan: the #1569 proof, then one pass over the documents of the
/// producer's languages by their ancestors, each step charged to `work`. Roots left out are
/// noted in `skipped`. A bound past `work` is the typed `bounded_work` error.
fn select(
    manifests: &[(String, Option<Vec<u8>>)],
    documents: &[(String, String, String)],
    languages: &[&str],
    work: &mut crate::references::work::Work,
    skipped: &mut Vec<NestedSkipped>,
) -> Result<(BTreeSet<String>, BTreeSet<String>)> {
    let roots = crate::references::nested_workspace_plan(manifests, work)?;
    for dir in &roots.refused {
        skipped.push(NestedSkipped {
            path: dir.clone(),
            reason: "refused".to_owned(),
        });
    }
    let proved: BTreeSet<&str> = roots.proved.iter().map(String::as_str).collect();
    let mut owning: BTreeSet<&str> = BTreeSet::new();
    if !proved.is_empty() {
        for (path, language, _) in documents {
            if !languages.contains(&language.as_str()) {
                continue;
            }
            for dir in ancestors(path) {
                ensure!(work.charge(1), "bounded_work: nested root planning");
                if proved.contains(dir) {
                    owning.insert(dir);
                }
            }
        }
    }
    let mut planned = BTreeSet::new();
    for dir in &roots.proved {
        if !owning.contains(dir.as_str()) {
            continue;
        }
        if planned.len() == max_roots() {
            skipped.push(NestedSkipped {
                path: dir.clone(),
                reason: "capped".to_owned(),
            });
        } else {
            planned.insert(dir.clone());
        }
    }
    let named = roots
        .named_outside
        .into_iter()
        .filter(|dir| planned.contains(dir))
        .collect();
    Ok((planned, named))
}

/// The metadata a nested-only artifact carries (#1636): the producer's tool and the version its
/// base recorded, so the delta's descriptor names the base's producer exactly.
pub fn metadata(tool: &str, version: &str, project_root: &str) -> types::Metadata {
    let mut tool_info = types::ToolInfo::new();
    tool_info.name = tool.to_owned();
    tool_info.version = version.to_owned();
    let mut metadata = types::Metadata::new();
    metadata.tool_info = Some(tool_info).into();
    metadata.project_root = project_root.to_owned();
    metadata.text_document_encoding = types::TextEncoding::UTF8.into();
    metadata
}

/// `artifact`, the output of `root` analysed alone (its paths relative to the root), as `Index`
/// fields in checkout paths: only the documents `root` owns, the first of a repeated path, with
/// the artifact's external symbols and `metadata` when given (never the artifact's own). With
/// the number of documents kept. A malformed artifact is `producer_output_invalid`.
pub fn rewrite(
    artifact: &[u8],
    root: &Root,
    metadata: Option<types::Metadata>,
) -> Result<(Vec<u8>, u64)> {
    let mut index = types::Index::parse_from_bytes(artifact)
        .map_err(|_| anyhow::anyhow!("producer_output_invalid: nested artifact wire"))?;
    let mut seen = BTreeSet::new();
    let documents = std::mem::take(&mut index.documents);
    for mut document in documents {
        let path = format!("{}/{}", root.dir, document.relative_path);
        if !root.documents.contains(&path) || !seen.insert(path.clone()) {
            continue;
        }
        document.relative_path = path;
        index.documents.push(document);
    }
    let kept = index.documents.len() as u64;
    index.metadata = metadata.into();
    let bytes = index
        .write_to_bytes()
        .context("producer_output_invalid: nested artifact encode")?;
    Ok((bytes, kept))
}

/// A root part's sidecar, before its entries are kept (#1690 B1a, B2).
#[derive(Debug, Eq, PartialEq)]
pub enum PartSidecar {
    /// The part has none: its documents' entries are `bare`.
    None,
    /// A session's sidecar, which the validator accepted against what the run had left.
    Session(crate::expansions::ValidatedSidecar),
    /// A cache hit's stored sidecar, not yet decoded.
    Cached(Vec<u8>),
    /// A cache hit whose stored sidecar is larger than what the run has left: it was not read.
    OverBudget,
}

/// A root's part the nested accumulator accepted: its sidecar entries, when it has a sidecar,
/// and what they hold of the run's expansion budget.
#[derive(Debug, Default, PartialEq)]
pub struct Kept {
    pub entries: Option<Vec<crate::expansions::Entry>>,
    pub charge: crate::expansions::Budget,
}

/// The nested accumulator's acceptance of one root's part (#1636, #1690 B2): its documents
/// must be the root's, its bytes must fit the artifact bound after `total` bytes already kept,
/// and its sidecar must fit what the run's expansion `budget` has left. The part's whole charge
/// (its sidecar's bytes, records and the live memory of its decoded entries) is committed to
/// `budget` only when the part is kept; a part refused on any path leaves `budget` unchanged.
pub fn accept_part(
    budget: &mut crate::expansions::Budget,
    total: u64,
    limit: u64,
    bytes: &[u8],
    sidecar: &PartSidecar,
    root: &Root,
) -> Result<Kept> {
    check_owned(bytes, root)?;
    ensure!(
        fits(total, bytes.len() as u64, limit),
        "limit_exceeded: producer artifact bytes"
    );
    keep_part(budget, sidecar, root)
}

/// The step of [`accept_part`] that keeps a root's sidecar entries (B1a, B2): the sidecar's
/// bytes, records and the live memory of its decoded form are charged to `budget` before it is
/// decoded, and stay charged while the entries are kept. A session's sidecar was validated
/// against what the run had left, on a copy of the budget; it is charged here, as a cache
/// hit's is. The entries are the root's in checkout paths, exactly those of the documents
/// [`rewrite`] keeps, each naming its part. Over the budget, nothing is kept or charged and the
/// root fails `limit_exceeded`.
pub fn keep_part(
    budget: &mut crate::expansions::Budget,
    sidecar: &PartSidecar,
    root: &Root,
) -> Result<Kept> {
    use crate::expansions::{Failure, Part};
    let over = |failure: Failure| match failure {
        Failure::Limit(limit) => anyhow::anyhow!("limit_exceeded: {limit}"),
        other => anyhow::anyhow!("producer_output_invalid: nested expansions ({other})"),
    };
    let mut trial = *budget;
    let (bytes, source) = match sidecar {
        PartSidecar::None => return Ok(Kept::default()),
        PartSidecar::OverBudget => anyhow::bail!("limit_exceeded: extension bytes"),
        PartSidecar::Session(validated) => (validated.bytes(), Part::Resident),
        PartSidecar::Cached(bytes) => (&bytes[..], Part::Cache),
    };
    let charge = trial.charge(bytes).map_err(over)?;
    let parsed = crate::expansions::parse(bytes)
        .map_err(|_| anyhow::anyhow!("producer_output_invalid: nested expansions"))?;
    let mut seen = BTreeSet::new();
    let mut kept = Vec::new();
    for mut entry in parsed.documents {
        let path = format!("{}/{}", root.dir, entry.path);
        if !root.documents.contains(&path) || !seen.insert(path.clone()) {
            continue;
        }
        entry.path = path;
        entry.source = Some(source);
        kept.push(entry);
    }
    *budget = trial;
    Ok(Kept {
        entries: Some(kept),
        charge,
    })
}

/// The per-root output cache (#1636): the rewritten output of each nested session's last
/// emission, under `<producer state>/nested/`, keyed by the root's content key. Disposable: a
/// missing, torn or foreign entry is a miss, and admission validates what a hit supplies.
pub struct Cache {
    dir: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    key: String,
    sha256: String,
    length: u64,
    documents: u64,
    /// The sidecar format stored with the output (#1690 B1a): `rax:1` with its entries'
    /// length and SHA-256, or `bare` without them. An entry written before it is a miss.
    format: String,
    expansions_sha256: Option<String>,
    expansions_length: Option<u64>,
}

/// The sidecar format of a cache entry that stored its root's entries (#1690).
const RAX_FORMAT: &str = "rax:1";
/// The format of a cache entry stored without them.
const BARE_FORMAT: &str = "bare";

/// A cache hit: the rewritten output, its document count, and the session's validated sidecar
/// it was stored with, still undecoded, when it was stored with one (#1690 B2).
#[derive(Debug, Eq, PartialEq)]
pub struct CacheHit {
    pub bytes: Vec<u8>,
    pub documents: u64,
    pub expansions: PartSidecar,
}

impl Cache {
    pub fn new(state: &Path) -> Self {
        Self {
            dir: state.join("nested"),
        }
    }

    fn paths(&self, session: &str) -> (PathBuf, PathBuf, PathBuf) {
        (
            self.dir.join(format!("{session}.scip")),
            self.dir.join(format!("{session}.json")),
            self.dir.join(format!("{session}.rax.json")),
        )
    }

    /// The cached output of `session` for `key`, with its document count and the sidecar it was
    /// stored with, read within `limit` bytes. A stored sidecar larger than `allowance`, what
    /// the run's expansion budget has left, is not read: the hit is [`PartSidecar::OverBudget`].
    /// A `bare` entry is never reported with a sidecar.
    pub fn get(&self, session: &str, key: &str, limit: u64, allowance: u64) -> Option<CacheHit> {
        let (scip, json, rax) = self.paths(session);
        let entry: Entry = serde_json::from_slice(&read_bounded(&json, 4096)?).ok()?;
        if entry.key != key || entry.length > limit {
            return None;
        }
        let expansions = match (
            entry.format.as_str(),
            &entry.expansions_sha256,
            entry.expansions_length,
        ) {
            (BARE_FORMAT, None, None) => PartSidecar::None,
            (RAX_FORMAT, Some(_), Some(length)) if length > allowance => PartSidecar::OverBudget,
            (RAX_FORMAT, Some(sha256), Some(length)) => {
                let bytes = read_bounded(&rax, length)?;
                if bytes.len() as u64 != length || hex::encode(Sha256::digest(&bytes)) != *sha256 {
                    return None;
                }
                PartSidecar::Cached(bytes)
            }
            _ => return None,
        };
        let bytes = read_bounded(&scip, entry.length)?;
        (bytes.len() as u64 == entry.length && hex::encode(Sha256::digest(&bytes)) == entry.sha256)
            .then_some(CacheHit {
                bytes,
                documents: entry.documents,
                expansions,
            })
    }

    /// Replace `session`'s entry: the bytes and the session's validated sidecar first, then the
    /// entry that names them, each written whole and renamed into place, so the output and its
    /// sidecar are stored under one write (#1690 B1a).
    pub fn put(
        &self,
        session: &str,
        key: &str,
        bytes: &[u8],
        documents: u64,
        expansions: Option<&crate::expansions::ValidatedSidecar>,
    ) -> Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .with_context(|| format!("create {}", self.dir.display()))?;
        let (scip, json, rax) = self.paths(session);
        let _ = fs::remove_file(&json);
        replace(&scip, bytes)?;
        let (format, expansions_sha256, expansions_length) = match expansions {
            Some(validated) => {
                let encoded = validated.bytes();
                replace(&rax, encoded)?;
                (
                    RAX_FORMAT,
                    Some(hex::encode(Sha256::digest(encoded))),
                    Some(encoded.len() as u64),
                )
            }
            None => {
                let _ = fs::remove_file(&rax);
                (BARE_FORMAT, None, None)
            }
        };
        let entry = Entry {
            key: key.to_owned(),
            sha256: hex::encode(Sha256::digest(bytes)),
            length: bytes.len() as u64,
            documents,
            format: format.to_owned(),
            expansions_sha256,
            expansions_length,
        };
        replace(&json, &serde_json::to_vec(&entry)?)
    }
}

fn read_bounded(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let staged = path.with_extension("tmp");
    let _ = fs::remove_file(&staged);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&staged)
        .with_context(|| format!("create {}", staged.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&staged, path).with_context(|| format!("rename {}", path.display()))?;
    Ok(())
}

/// Whether the merged artifact stays within the batch's artifact bound after adding `more`
/// bytes to `so_far`.
pub fn fits(so_far: u64, more: u64, limit: u64) -> bool {
    so_far.checked_add(more).is_some_and(|total| total <= limit)
}

/// Check that a cache hit or an emission names only documents its root owns.
pub fn check_owned(bytes: &[u8], root: &Root) -> Result<()> {
    let scan = super::batch::scan_artifact(bytes)?;
    ensure!(
        scan.documents.is_subset(&root.documents),
        "producer_output_invalid: nested document outside its root"
    );
    Ok(())
}
