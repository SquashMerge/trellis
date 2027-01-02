//! View-time, source-witnessed module references. Structural mappings are not bindings.
use crate::model::IndexPin;
use crate::native_evidence::{Declaration, DeclarationRole, DocumentKey};
use crate::store::mcp_read::McpProducerReference;
use crate::syntax_bounds::{self, DEPTH, VISITS};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tree_sitter::{Node, Tree};
use work::{SITES, Work, owner_step, site_limit};

pub(crate) mod callers;
mod canonical;
mod cargo_workspace;
mod catalog_digest;
mod charge_plan;
pub(crate) mod completeness;
pub(crate) mod declaration_owners;
use declaration_owners::{Attribution, OwnerCounts};
pub mod external;
pub(crate) mod item_path;
use item_path::{EdgePaths, ItemPath, PathMatch, PathSelection, PathTallies};
mod java;
mod javascript;
mod js_workspace;
mod package_parts;
use package_parts::{ExternalPackageTable, SourcePackageDescriptors};
#[cfg(all(test, feature = "test-support"))]
mod glob_reexport_tests;
mod incremental;
#[cfg(all(test, feature = "test-support"))]
mod incremental_tests;
pub(crate) use cargo_workspace::nested_workspace_plan;
pub(crate) use charge_plan::SourceChargePlan;
pub use incremental::ReferenceReplayTrace;
pub(crate) use incremental::SourceFacts;
pub(crate) use incremental::{
    KeptRead, KeptSyntax, ReferencePreparation, finish_incremental, prepare_incremental,
};
pub(crate) use javascript::relative_module;
#[cfg(feature = "test-support")]
pub use work::{
    ReferenceWorkLimitForTests, ReferenceWorkLimitGuardForTests, SiteLimitGuardForTests,
    set_reference_work_limit_for_tests, set_site_limit_for_tests,
};
pub(crate) mod parallel_check;
mod python;
mod rust;
pub(crate) use rust::feature_name;
mod shared;
pub mod tsconfig;
pub(crate) mod work;

pub(crate) const FOLLOW: usize = 4;

const SOURCE_BYTES: usize = 2 * 1024 * 1024;
const TOTAL_BYTES: usize = 256 * 1024 * 1024;

pub use crate::architecture_inputs::{
    DocumentInput, DocumentSemantic, SemanticAnchor, SemanticMetadata, SemanticOutcome,
    SemanticRelationship, Snapshot,
};
#[derive(Debug)]
pub struct Projection {
    pub data: Value,
    /// Owner counts for the grouped explain's source, by (test, edge index).
    pub(crate) owners: BTreeMap<(bool, usize), OwnerCounts>,
    pub(crate) unresolved_owners: [OwnerCounts; 2],
    // Rules assign layers across the full snapshot, whatever the source filter selects.
    pub(crate) modules: Vec<Value>,
    /// Exact reference-site coverage per source path and role (test = true):
    /// scanned sites, sites with at least one mapped target, and unresolved sites.
    /// Architecture sums it per layer; it is bounded by the scanned documents.
    pub(crate) coverage: BTreeMap<(String, bool), SiteCoverage>,
    /// With a call classifier (#1266): for each edge to a module that has a call, by its
    /// role (test = true) and its index in `production` or `tests`, how its calls are
    /// classified. Never serialized.
    pub(crate) calls: Option<BTreeMap<(bool, usize), EdgeCalls>>,
    /// The crate bindings of every Rust document of the snapshot, whatever the source filter
    /// selects (#1274).
    pub(crate) rust_crates: Arc<RustCrates>,
    /// With path selections (#1270): for each edge to a Rust package that one of them
    /// selects, by its role, its index in `production` or `tests` and the selection's index
    /// in `path_selections`, the edge's sites under it. An edge with no matched or unknown
    /// site has no entry. Never serialized.
    pub(crate) paths: BTreeMap<(bool, usize, usize), EdgePaths>,
    /// The path selections `paths` answers, sorted and distinct.
    pub(crate) path_selections: Vec<PathSelection>,
    /// #1688: the answer's sites, partitioned once before sampling, and the documents whose
    /// uncovered source could hold another site of it. Never serialized here.
    pub(crate) scope: completeness::Scope,
}

/// Each Rust document's proved crate and what that crate's own manifest binds (#1274): how
/// the interface extractor proves that a client crate's name is that external package.
#[derive(Debug, Default)]
pub(crate) struct RustCrates {
    packages: external::RustPackages,
    /// Each Rust document a unique, witnessed module chain reaches from one crate root, by
    /// key: that root's path, and whether that crate is proved to be of edition 2018 or later.
    roots: BTreeMap<DocumentKey, (String, bool)>,
    /// The same chains by crate root path: the paths of the documents each root reaches,
    /// so a module path is looked up per crate rather than scanned per document (#1671).
    crates: BTreeMap<String, BTreeSet<String>>,
}

impl RustCrates {
    fn new(catalogs: &Catalogs, docs: &[&DocumentInput]) -> Self {
        Self::from_roots(
            catalogs.packages.clone(),
            catalogs
                .rust
                .crate_roots()
                .into_iter()
                .map(|(document, root, modern)| {
                    (
                        docs[document].key.clone(),
                        (docs[root].key.path.clone(), modern),
                    )
                })
                .collect(),
        )
    }

    fn from_roots(
        packages: external::RustPackages,
        roots: BTreeMap<DocumentKey, (String, bool)>,
    ) -> Self {
        let mut crates: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (document, (root, _)) in &roots {
            crates
                .entry(root.clone())
                .or_default()
                .insert(document.path.clone());
        }
        Self {
            packages,
            roots,
            crates,
        }
    }

    /// Whether `name`, in the crate of `document`, is the external package of that same name:
    /// a registry or git dependency the crate's own manifest declares under it (#1265). A
    /// document no proved crate root reaches binds nothing.
    pub(crate) fn binds(&self, document: &DocumentKey, name: &str) -> bool {
        let Some((root, _)) = self.roots.get(document) else {
            return false;
        };
        matches!(
            self.packages.binding(&document.source_set_id, root, name),
            Some(external::RustBinding::Package(package))
                if !package.identity.standard_library && package.identity.package == name
        )
    }

    /// The crate root `document`'s proved module chain reaches, by path, and whether that
    /// crate is proved to be of edition 2018 or later; `None` when no proved chain reaches it.
    pub(crate) fn root(&self, document: &DocumentKey) -> Option<(&str, bool)> {
        self.roots
            .get(document)
            .map(|(root, modern)| (root.as_str(), *modern))
    }

    /// The stable lookup keys a crate-relative Rust module path could spell (#1671). `path`
    /// is the `::`-joined path below the crate root (`a::b::f`). For each document a proved
    /// module chain reaches, whose module path below its crate root is a proper prefix of
    /// `path`, the key is that document's path, `::`, and the rest of `path`. A proved chain
    /// follows only `mod` items without a custom path, so the document of module `a::b` is
    /// `<root directory>/a/b.rs` or `/a/b/mod.rs`, and the root itself is the empty module;
    /// `mod` is never a segment, so `mod.rs` is only its directory's module.
    ///
    /// Each crate is probed one prefix at a time, from its root down, and stops at the first
    /// prefix that names no reached file or directory, with `check` before each probe and
    /// before anything proportional to `path`: the work is bounded by crates and the depth
    /// of their module trees, never every reached document. Each rest of `path` is
    /// borrowed, and a key is formatted only on a hit. Every crate whose module tree matches
    /// contributes; the keys are compared exactly afterwards, each only in the document it
    /// was derived for, so they come by that document's path.
    pub(crate) fn module_path_keys(
        &self,
        path: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<BTreeMap<String, BTreeSet<String>>> {
        check()?;
        let mut keys: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (root, reached) in &self.crates {
            check()?;
            if reached.contains(root) {
                keys.entry(root.clone())
                    .or_default()
                    .insert(format!("{root}::{path}"));
            }
            let mut module = root
                .rsplit_once('/')
                .map_or(String::new(), |(directory, _)| directory.to_owned());
            let mut rest = path;
            // Each module prefix, while a segment remains after it.
            while let Some((segment, after)) = rest.split_once("::") {
                check()?;
                if segment == "mod" {
                    break;
                }
                if !module.is_empty() {
                    module.push('/');
                }
                module.push_str(segment);
                for file in [format!("{module}.rs"), format!("{module}/mod.rs")] {
                    // The root's own file is its crate's empty module path, never a module.
                    if file != *root && reached.contains(&file) {
                        let key = format!("{file}::{after}");
                        keys.entry(file).or_default().insert(key);
                    }
                }
                // A deeper module's file is under this prefix's directory; with no reached
                // file there, no deeper prefix can match.
                let below = format!("{module}/");
                if !reached
                    .range::<str, _>((
                        std::ops::Bound::Included(below.as_str()),
                        std::ops::Bound::Unbounded,
                    ))
                    .next()
                    .is_some_and(|next| next.starts_with(&below))
                {
                    break;
                }
                rest = after;
            }
        }
        Ok(keys)
    }

    /// Each document's crate root and edition proof, for a canonical comparison.
    fn canonical(&self) -> Value {
        json!(
            self.roots
                .iter()
                .map(|(key, (root, modern))| {
                    json!([key.source_set_id, key.language, key.path, root, modern])
                })
                .collect::<Vec<_>>()
        )
    }
}

/// How a `within` access rule sees the call sites of one edge (#1266): every call site
/// counted by class, and a sample of the judged ones.
#[derive(Debug, Default)]
pub(crate) struct EdgeCalls {
    pub(crate) judged: usize,
    pub(crate) inherited: usize,
    pub(crate) unproven: usize,
    /// Judged call sites in site order, at most the read's sample limit, from the call
    /// sites the base keeps for the edge.
    pub(crate) sites: Vec<Value>,
    pub(crate) owners: OwnerCounts,
}

/// One call site of an edge to a module (#1266), as a `within` access rule classifies it.
/// Rule-independent: it depends only on the source's own resolution. Its target is named by
/// syntax ID, so a source kept while its target document changes (#1301) still names it.
#[derive(Clone, Debug)]
pub(crate) struct CallFact {
    /// The index of the site's owner among its source's declarations.
    pub(crate) owner: Option<u32>,
    /// The internal declaration its semantic binding resolves it to: the target's document
    /// and the declaration's syntax ID.
    pub(crate) target: Option<(Arc<DocumentKey>, Arc<str>)>,
    /// The site is inside the body of a Java anonymous class (or an enum constant's body),
    /// a type no declaration records.
    pub(crate) anonymous: bool,
    /// The site's position among its source's sites.
    ordinal: u32,
    attribution: Attribution,
}

/// The class of one call site under a `within` access rule (#1266).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallClass {
    /// The call is judged: it can deviate.
    Judged,
    /// It calls a member of a type in its caller's supertype closure: exempt.
    Inherited,
    /// Whether it is inherited could not be proved: never judged.
    Unproven,
}

/// What classifies call sites for `within` access rules (#1266); the rules evaluation builds
/// it from the snapshot.
pub(crate) trait CallClassifier: Sync {
    /// The class of `fact`, a call site of the source document `(language, path)`.
    fn classify(&self, source: (&str, &str), fact: &CallFact) -> CallClass;
}

/// What a rules evaluation needs a projection to judge per site, before sampling: the
/// classes of calls for `within` access rules (#1266) and the sites under the paths access
/// rules select (#1270).
#[derive(Clone, Copy, Default)]
pub(crate) struct SiteRules<'a> {
    pub(crate) calls: Option<&'a dyn CallClassifier>,
    /// Sorted and distinct.
    pub(crate) paths: &'a [PathSelection],
    /// Only a grouped explain carries the selected source's owner counts into the projection.
    pub(crate) group_path: Option<&'a str>,
}
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct SiteCoverage {
    pub sites: usize,
    pub mapped: usize,
    pub unresolved: usize,
    /// Sites mapped or bound outside the checkout by a semantic binding (#523, #936).
    pub semantic: usize,
}
/// Every resolved reference of one revision, by source document, before path selection and
/// sampling (#556). It keeps no source text, so a checkout can hold it between reads.
/// `select` turns it into a `Projection`; `project` is exactly these two steps.
pub struct ReferenceBase {
    pin: IndexPin,
    /// Every snapshot document feeds resolution, so path selection does not narrow these.
    partial_files: Vec<syntax_bounds::PartialFile>,
    identities: Vec<Identity>,
    modules: Vec<Value>,
    /// The sources in `identities` order; a source outside the scan stays `None`. Each is
    /// shared, so a later result can keep a source that did not change (#1301).
    sources: Vec<Option<Arc<SourceReferences>>>,
    external_packages: ExternalPackageTable,
    rust_catalog_digest: [u8; 32],
    python_catalog_digest: [u8; 32],
    javascript_catalog_digest: [u8; 32],
    java_catalog_digest: [u8; 32],
    source_facts: Vec<SourceFacts>,
    /// Every Rust document's crate bindings (#1274).
    rust_crates: Arc<RustCrates>,
    /// Language to selected producer.
    producers: BTreeMap<String, String>,
    /// How many projected documents (#620) are in each read status: older basis, catching
    /// up, needs re-import. Counts only (#932, follows owner ruling #930 2026-11-12), so an
    /// answer stays small however many documents are catching up.
    document_status: [usize; 3],
    /// The most sites each edge keeps; `select` samples at most this many.
    sample_limit: usize,
    work_used: usize,
}
/// One source document's resolved sites.
#[derive(Clone)]
struct SourceReferences {
    projection: Option<crate::model::SemanticProjection>,
    /// The reading this source's semantic sites were materialized for, when it has any: a
    /// later core rebases a reused source to its own (#1310).
    reading: Option<crate::architecture_inputs::SemanticReading>,
    /// By target, stored role (test = true) and the sites' feature gates.
    edges: BTreeMap<(Target, bool, Vec<String>), EdgeSites>,
    unresolved: Vec<(Site, &'static str)>,
    unresolved_owners: BTreeMap<(bool, Vec<String>), OwnerCounts>,
    /// Modules that prove this source's mapped sites.
    proof: BTreeSet<usize>,
    packages: BTreeSet<external::ExternalIdentity>,
    /// Coverage per stored role (test = true) and feature gates.
    coverage: BTreeMap<(bool, Vec<String>), SiteCoverage>,
    mapped: usize,
    semantic: usize,
    /// A Rust module's named `pub` and `pub(crate)` re-exports (#1712), by the key each
    /// spells below this file, from its import site's structural resolution.
    reexports: BTreeMap<String, Reexport>,
    /// A Rust module's `pub` and `pub(crate)` glob re-exports (#1717), by the module's key
    /// below this file, from each glob site's structural resolution: never the names a
    /// glob passes on, which a lookup reads from the source module on demand.
    globs: BTreeMap<String, ModuleGlobs>,
    /// #1688: what proves each recorded site, in ordinal order, before sampling.
    proofs: Vec<completeness::SiteProof>,
}
#[cfg(all(test, feature = "test-support"))]
impl ReferenceBase {
    /// The sampled and unresolved sites of every source, and the unused slots of their lists
    /// (#1406).
    pub(crate) fn site_capacity_for_tests(&self) -> (usize, usize) {
        self.sources
            .iter()
            .flatten()
            .fold((0, 0), |(sites, spare), source| {
                let held = source.unresolved.len()
                    + source
                        .edges
                        .values()
                        .map(|edge| edge.calls.len() + edge.others.len() + edge.witnesses.len())
                        .sum::<usize>();
                (sites + held, spare + source.spare_capacity())
            })
    }
}

impl SourceReferences {
    /// Gives the source's site lists their lengths as capacity, once it is resolved (#1406):
    /// most edges sample one site in a list that grew to four.
    fn shrink_to_fit(&mut self) {
        self.unresolved.shrink_to_fit();
        self.proofs.shrink_to_fit();
        for edge in self.edges.values_mut() {
            edge.calls.shrink_to_fit();
            edge.others.shrink_to_fit();
            edge.call_facts.shrink_to_fit();
            edge.witnesses.shrink_to_fit();
            edge.membership.shrink_to_fit();
            edge.witness_counts = BTreeMap::new();
            edge.path_counts = BTreeMap::new();
        }
    }

    #[cfg(all(test, feature = "test-support"))]
    fn spare_capacity(&self) -> usize {
        self.unresolved.capacity() - self.unresolved.len()
            + self
                .edges
                .values()
                .map(|edge| {
                    edge.calls.capacity() - edge.calls.len() + edge.others.capacity()
                        - edge.others.len()
                        + edge.call_facts.capacity()
                        - edge.call_facts.len()
                        + edge.witnesses.capacity()
                        - edge.witnesses.len()
                        + edge.membership.capacity()
                        - edge.membership.len()
                })
                .sum::<usize>()
    }
}

/// The sites of one (target, role) edge: exact counts, and call-first samples (R5).
#[derive(Clone, Default)]
struct EdgeSites {
    count: usize,
    semantic: usize,
    /// Source-local ordinals before sampling, with their complete semantic-site status.
    /// Each entry is bounded by the existing charged native-target resolution step.
    /// Reverse selection unions these facts rather than double-counting multi-target sites.
    membership: Vec<(u32, bool)>,
    kinds: KindCounts,
    owners: OwnerCounts,
    calls: Vec<Site>,
    others: Vec<Site>,
    /// Every call site of an edge to a module, unsampled (#1266).
    call_facts: Vec<CallFact>,
    /// Call sites to a module past the call sample, kept as evidence a `within` access rule
    /// can show (#1266): for each distinct owner, target and anonymous flag, the first
    /// sites up to the sample limit, counting those in `calls`. A call's class depends on
    /// those three alone, so the first judged calls of the edge, up to the sample limit, are
    /// always kept here or in `calls`.
    witnesses: Vec<Site>,
    /// How many calls of each key the edge has seen while its source resolves.
    witness_counts: BTreeMap<WitnessKey, usize>,
    /// On an edge to a Rust package (#1270): its sites by the path each names, counted
    /// exactly. Past the samples, `witnesses` keeps the first calls and the first other
    /// sites of each path, up to the sample limit, so a path selection's first sites are
    /// always kept.
    paths: PathTallies,
    /// How many calls (true) and other sites of each path the edge has seen while its
    /// source resolves.
    path_counts: BTreeMap<(Arc<ItemPath>, bool), usize>,
}

/// What a call's class depends on (#1266): its owner, its bound target and whether it is in
/// a Java anonymous class body.
type WitnessKey = (Option<u32>, Option<(Arc<DocumentKey>, Arc<str>)>, bool);
/// What a site is: the closed `relationKind` vocabulary.
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RelationKind {
    Reference,
    Import,
    Call,
    Type,
}
impl RelationKind {
    fn from_raw(kind: &'static str) -> Self {
        match kind {
            // #1271: a path reach site is an import of the module at its path.
            "import"
            | rust::reach::PATH_ATTRIBUTE
            | rust::reach::INCLUDE
            | rust::reach::CARGO_PATH => Self::Import,
            "call" => Self::Call,
            "type" => Self::Type,
            _ => Self::Reference,
        }
    }
}
/// Exact site counts per relation kind of one edge or aggregated row.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub(crate) struct KindCounts {
    call: usize,
    r#type: usize,
    import: usize,
    reference: usize,
}
impl KindCounts {
    pub(crate) fn total(self) -> usize {
        self.call + self.r#type + self.import + self.reference
    }

    fn merge(&mut self, other: &Self) {
        self.call += other.call;
        self.r#type += other.r#type;
        self.import += other.import;
        self.reference += other.reference;
    }
    fn add(&mut self, kind: RelationKind) {
        match kind {
            RelationKind::Call => self.call += 1,
            RelationKind::Type => self.r#type += 1,
            RelationKind::Import => self.import += 1,
            RelationKind::Reference => self.reference += 1,
        }
    }
}
/// The declaration that encloses a site.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SiteOwner {
    syntax_id: String,
    name: Option<String>,
    stable_lookup_key: Option<String>,
}
/// The declaration a semantic binding resolves a site to.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceTarget {
    syntax_id: String,
    display_key: String,
    document: DocumentKey,
    lines: Lines,
}
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
struct Identity {
    source_set_id: String,
    language: String,
    path: String,
    sid: String,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Site {
    owner_syntax_id: Option<String>,
    role: Option<&'static str>,
    range: crate::native_evidence::Range,
    lines: Option<Lines>,
    relation_kind: RelationKind,
    spelling: String,
    call_id: Option<String>,
    caller: Option<callers::Caller>,
    caller_reason: Option<&'static str>,
    owner: Option<SiteOwner>,
    /// Set only when a semantic binding resolves the site to an indexed declaration.
    target: Option<ReferenceTarget>,
    /// Why `target` is null: `structural_only`, `unresolved`, `external` or `ambiguous`.
    target_reason: Option<&'static str>,
    /// `structural` (captured syntax conventions) or `semantic` (a producer binding, labelled
    /// with its freshness).
    mapping: &'static str,
    /// The semantic binding's provenance; null for structural sites. A rejoined proof's is
    /// minted again per core from its metadata's raw proof (#1310).
    provenance_id: Option<String>,
    #[serde(flatten)]
    semantic_metadata: SemanticMetadata,
    /// The features of the `cfg(feature = "..")` gates on a production Rust site, sorted and
    /// distinct (#988). A read that names one as a test feature reports the site as test.
    #[serde(skip)]
    gates: Vec<String>,
    /// The site's position among its source's sites: the order of merged samples.
    #[serde(skip)]
    ordinal: usize,
    /// The index of `owner_syntax_id` among the source's declarations (#1266).
    #[serde(skip)]
    owner_index: Option<u32>,
    #[serde(skip)]
    attribution: Attribution,
    /// The site is inside a Java anonymous class body (#1266).
    #[serde(skip)]
    anonymous: bool,
    /// The internal declaration of `target`: its document and syntax ID (#1266).
    #[serde(skip)]
    target_declaration: Option<(Arc<DocumentKey>, Arc<str>)>,
    /// On an edge to a Rust package, the path the site names below the package root
    /// (#1270), shared with the edge's tally of that path.
    #[serde(skip)]
    item: Option<Arc<ItemPath>>,
}
#[derive(Clone, Copy, Serialize)]
struct Lines {
    start: usize,
    end: usize,
}
#[derive(Clone, Serialize)]
pub(crate) struct RawSite {
    start: usize,
    end: usize,
    kind: &'static str,
    spelling: String,
    destination: std::result::Result<Vec<String>, &'static str>,
    namespace: Option<u8>,
    /// #1271: the range of the `mod` item a `#[path]` site's attribute applies to, found
    /// once when the site is extracted. The site takes that item's role.
    #[serde(skip)]
    attributed: Option<(usize, usize)>,
}
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Target {
    Native(usize),
    External(external::ExternalIdentity),
}
#[derive(Default, Hash)]
struct SiteResolution {
    targets: BTreeSet<Target>,
    proof: BTreeSet<usize>,
    residual: Option<&'static str>,
    /// For a Rust site that reaches an external package, the path it names below the
    /// package root (#1270).
    item: Option<ItemPath>,
    /// For a Rust module's named `pub` or `pub(crate)` import, what it re-exports (#1712).
    reexport: Option<ReexportSite>,
    /// For a Rust module's `pub` or `pub(crate)` glob import, its source module (#1717).
    glob_reexport: Option<GlobSite>,
    /// The targets are those of each name the statement imports, not of the path before them,
    /// so no current semantic evidence at this site replaces them or the residual. Set for a
    /// Python `from P import a, b` whose `P` is a package (#1956), and for a Rust import of a
    /// `mod name;`, unless the module is unproved and nothing else can have the name (#1959).
    per_name: bool,
}
/// A Rust module's `pub` or `pub(crate)` glob import (#1717), as its own site's resolution
/// proved it: the module's key below its file (`""`, or `inline` inside inline modules),
/// the names that module binds without a declaration of its own, and the glob's source.
#[derive(Hash)]
struct GlobSite {
    suffix: String,
    named: BTreeSet<String>,
    resolution: GlobResolution<(usize, String)>,
}
/// What a glob's path names (#1717).
#[derive(Hash)]
enum GlobResolution<T> {
    /// Its source modules, all in the importing crate: one, or one per `cfg` variant.
    Modules(BTreeSet<T>),
    /// Unknown after the resolver stopped at its [`FOLLOW`] bound.
    Bounded,
    /// Unknown for any other reason, or reaching another crate: not followed.
    Unproved,
}
/// A Rust module's glob re-exports (#1717): the names it binds without a declaration of its
/// own, which shadow every glob's, and each glob's source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModuleGlobs {
    pub(crate) named: BTreeSet<String>,
    pub(crate) sources: BTreeSet<GlobSource>,
}
/// Where a Rust glob re-export reads its names (#1717).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum GlobSource {
    /// A module: its document and its key below that file.
    Module(DocumentKey, String),
    /// The glob's path passed the resolver's chain bound.
    Bounded,
}
/// A Rust module's named `pub` or `pub(crate)` import (#1712), as its own site's resolution
/// proved it: the key it spells below its file (`B`, or `inline::B` inside inline modules)
/// and what that binds.
#[derive(Hash)]
struct ReexportSite {
    suffix: String,
    /// The import's range, when it renames (`as C`): its alias is a declaration too.
    alias: Option<(usize, usize)>,
    resolution: ReexportResolution,
}
#[derive(Hash)]
enum ReexportResolution {
    /// Every declaration the import binds, in either namespace, by document and syntax ID,
    /// all in the importing crate.
    Proved(BTreeSet<(usize, String)>),
    /// Unknown after the resolver stopped at its [`FOLLOW`] bound.
    Bounded,
    /// Unknown for any other reason, or reaching another crate: not followed.
    Unproved,
}
/// What the derived keys of a Rust module path name through re-exports (#1712).
#[derive(Default)]
pub(crate) struct RustReexports {
    /// The proved declarations, by document and syntax ID.
    pub(crate) declarations: BTreeMap<DocumentKey, BTreeSet<String>>,
    /// The alias declarations (`use a::B as C`) those stand for, by document and syntax ID:
    /// the path names the target instead.
    pub(crate) aliases: BTreeMap<DocumentKey, BTreeSet<String>>,
    /// Whether one of them is past the resolver's chain bound.
    pub(crate) bounded: bool,
    /// The keys a named re-export binds, proved or past its bound (#1717): they shadow every
    /// glob's item.
    pub(crate) keys: BTreeSet<String>,
}
/// One hop of Rust glob re-exports from the derived keys of a module path (#1717).
#[derive(Default)]
pub(crate) struct RustGlobStep {
    /// The keys the followed globs spell in their source modules, by document path.
    pub(crate) keys: BTreeMap<String, BTreeSet<String>>,
    /// Whether one of those globs' paths is past the resolver's chain bound.
    pub(crate) bounded: bool,
}
/// What a Rust module's named `pub` and `pub(crate)` re-exports of one key bind (#1712), by
/// the key they spell below their file. Each import counts on its own: one proved, one past
/// the chain bound, both kept. An import the resolver could not prove for any other reason
/// adds nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reexport {
    /// The proved declarations, by document and syntax ID.
    pub(crate) declarations: BTreeSet<(DocumentKey, String)>,
    /// The syntax IDs of this file's alias declarations (`use a::B as C`) that proved
    /// imports stand for: a path names the target, not the `use` that renames it.
    pub(crate) aliases: BTreeSet<String>,
    /// One of the imports passed the resolver's chain bound: a lookup with no other target
    /// refuses.
    pub(crate) bounded: bool,
}
impl SiteResolution {
    fn unknown(reason: &'static str) -> Self {
        Self {
            residual: Some(reason),
            ..Self::default()
        }
    }
}

/// The closed path-glob grammar shared by architecture request surfaces.
pub fn valid_path_glob(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains(['\\', '\0', ':', '[', ']', '{', '}', '!'])
        && !path
            .split('/')
            .any(|part| matches!(part, "" | "." | "..") || (part.contains("**") && part != "**"))
        && globset::GlobBuilder::new(path)
            .literal_separator(true)
            .backslash_escape(false)
            .build()
            .is_ok()
}

/// A references `prefix` (#837): a checkout-relative directory of at most 4096 bytes with
/// `/` separators and an optional trailing `/`, and no empty, `.` or `..` segment,
/// backslash, `:` or NUL. Returns it normalized, without the trailing `/`.
pub fn directory_prefix(prefix: &str) -> Option<&str> {
    let normalized = prefix.strip_suffix('/').unwrap_or(prefix);
    (prefix.len() <= 4096
        && !normalized.is_empty()
        && !normalized.starts_with('/')
        && !normalized.contains(['\\', ':', '\0'])
        && normalized
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..")))
    .then_some(normalized)
}

pub fn project(
    snapshot: &Snapshot,
    paths: &[String],
    sample_limit: usize,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Projection> {
    project_under(snapshot, paths, None, sample_limit, check)
}

/// [`project`] of only the sources under the directory `prefix` (#837): a normalized
/// checkout-relative directory without a trailing `/`.
pub fn project_under(
    snapshot: &Snapshot,
    paths: &[String],
    prefix: Option<&str>,
    sample_limit: usize,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Projection> {
    project_where(snapshot, paths, prefix, None, &[], sample_limit, check)
}

/// [`project_under`] of only the sources whose path is in `files`, when it is given: the
/// files of the apps an `app` argument names (#851). A production site under a `cfg` gate of
/// one of `test_features` is reported as test (#988).
pub fn project_where(
    snapshot: &Snapshot,
    paths: &[String],
    prefix: Option<&str>,
    files: Option<&BTreeSet<String>>,
    test_features: &[String],
    sample_limit: usize,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Projection> {
    project_configured(
        snapshot,
        Sources {
            paths,
            prefix,
            files,
            test_features,
        },
        sample_limit,
        crate::parallel::default_workers(),
        check,
    )
    .map(|(projection, _)| projection)
}

/// [`project_where`] with each edge's sites judged as `rules` asks: calls classified (#1266)
/// and paths matched (#1270). Their samples are drawn from up to [`MAX_SAMPLE_LIMIT`] kept
/// sites per edge, as a revision's core keeps them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn project_classified(
    snapshot: &Snapshot,
    paths: &[String],
    prefix: Option<&str>,
    files: Option<&BTreeSet<String>>,
    test_features: &[String],
    sample_limit: usize,
    rules: SiteRules<'_>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Projection> {
    ensure!(
        (1..=MAX_SAMPLE_LIMIT).contains(&sample_limit),
        "invalid_request: reference sample limit"
    );
    let sources = Sources {
        paths,
        prefix,
        files,
        test_features,
    };
    let request = parallel_check::RequestCheck::new(check);
    let workers = crate::parallel::default_workers().clamp(1, crate::parallel::MAX_WORKERS);
    let result = resolve(snapshot, sources, MAX_SAMPLE_LIMIT, workers, &request)
        .and_then(|base| base.select_inner(sources, sample_limit, rules, &mut request.worker()));
    request.result(result)
}

/// The sources a read selects: those any `paths` glob matches (every source without one),
/// and only under the directory `prefix` when it is given (#837), and only in `files` when it
/// is given (#851).
#[derive(Clone, Copy)]
struct Sources<'a> {
    paths: &'a [String],
    prefix: Option<&'a str>,
    files: Option<&'a BTreeSet<String>>,
    /// The Cargo features whose gates mark test code for this read (#988). Selection only:
    /// resolution records every gate.
    test_features: &'a [String],
}

/// The opt-in display projection never feeds rules, calls, or a shared architecture core.
pub(crate) struct DisplaySelection<'a> {
    pub paths: &'a [String],
    pub prefix: Option<&'a str>,
    pub files: Option<&'a BTreeSet<String>>,
    pub destinations: Option<&'a BTreeSet<String>>,
    pub test_features: &'a [String],
    pub sample_limit: usize,
    pub checkout_partial_files: bool,
    /// #1688: whether the read adds `completeness`, which probes the index. MCP answers do;
    /// the CLI keeps its own contract.
    pub completeness: bool,
}

/// The documents a display read loads, shared by its directions, so each is loaded and parsed
/// at most once (#2183).
pub(crate) struct DisplayDocuments<D = DocumentInput> {
    documents: BTreeMap<DocumentKey, DisplayDocument<D>>,
    /// Producer sites get no owner lookup key: the caller adds those of the rows it shows, with
    /// [`Self::add_lookup_keys`], or shows none.
    keys_later: bool,
}

struct DisplayDocument<D> {
    input: D,
    /// Whether a producer site starts in it, not only ends.
    source: bool,
    tree: std::sync::OnceLock<Tree>,
    keys: std::sync::OnceLock<BTreeMap<String, String>>,
}

impl<D: std::borrow::Borrow<DocumentInput>> DisplayDocuments<D> {
    pub(crate) fn new(keys_later: bool) -> Self {
        Self {
            documents: BTreeMap::new(),
            keys_later,
        }
    }

    fn load(
        &mut self,
        key: &DocumentKey,
        document: &mut impl FnMut(&DocumentKey) -> Result<D>,
    ) -> Result<()> {
        if !self.documents.contains_key(key) {
            self.documents.insert(
                key.clone(),
                DisplayDocument {
                    input: document(key)?,
                    source: false,
                    tree: Default::default(),
                    keys: Default::default(),
                },
            );
        }
        Ok(())
    }

    /// Keeps what [`Self::add_lookup_keys`] can need once every direction is selected: the
    /// documents that sites start in, without their trees.
    pub(crate) fn finish(&mut self) {
        self.documents.retain(|_, document| document.source);
        for document in self.documents.values_mut() {
            document.tree.take();
        }
    }

    /// Adds the owner lookup keys that [`Self::keys_later`] left out of an edge's producer sites.
    /// Such a site has the marker of [`mark_recovered_display_sites`]. Any other row stays as it is.
    pub(crate) fn add_lookup_keys(
        &self,
        edge: &mut Value,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        let source = edge.get("source").cloned().unwrap_or_default();
        let field = |name: &str| source[name].as_str().unwrap_or_default().to_owned();
        let sites = edge.get_mut("sites").and_then(Value::as_array_mut);
        for site in sites.into_iter().flatten() {
            if !site[RECOVERED_DISPLAY_SITE].is_object() || site["owner"].is_null() {
                continue;
            }
            let key = DocumentKey {
                source_set_id: field("sourceSetId"),
                language: field("language"),
                path: field("path"),
            };
            let document = self
                .documents
                .get(&key)
                .context("store_unavailable: reference display source absent")?;
            let keys = match document.keys.get() {
                Some(keys) => keys,
                None => {
                    #[cfg(test)]
                    count_display_parses(0, 1);
                    let keys = callers::lookup_keys(document.input.borrow(), check)?;
                    document.keys.get_or_init(|| keys)
                }
            };
            let owner = site["owner"]["syntaxId"].as_str().unwrap_or_default();
            site["owner"]["stableLookupKey"] = json!(keys.get(owner));
        }
        Ok(())
    }
}

#[cfg(test)]
impl DisplayDocuments {
    /// One loaded document without lookup keys yet, and an edge from it whose site needs one.
    pub(crate) fn without_keys() -> (Self, Value) {
        let text = "pub struct S;\nimpl S { pub fn user() {} }\n";
        let document = parallel_tests::snapshot_of(&[("src/a.rs", text)])
            .documents
            .remove(0);
        let owner = document
            .declarations
            .iter()
            .find(|decl| decl.name.as_deref() == Some("user"))
            .unwrap();
        let edge = json!({"source":document.key,"semanticSites":1,"sites":[{
            (RECOVERED_DISPLAY_SITE):{},"provenanceId":"proof",
            "owner":{"syntaxId":owner.syntax_id,"name":"user","stableLookupKey":null}}]});
        let (key, mut document) = (document.key.clone(), Some(document));
        let mut documents = Self::new(true);
        documents
            .load(&key, &mut |_| Ok(document.take().unwrap()))
            .unwrap();
        (documents, edge)
    }
}
#[cfg(test)]
thread_local! {
    /// The documents display reads on this thread parsed for their syntax tree, and those they
    /// derived lookup keys for (#2183).
    static DISPLAY_PARSES: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}
#[cfg(test)]
fn count_display_parses(trees: usize, keys: usize) {
    DISPLAY_PARSES.with(|counts| {
        let before = counts.get();
        counts.set((before.0 + trees, before.1 + keys));
    });
}
#[cfg(all(test, feature = "test-support"))]
fn take_display_parses() -> (usize, usize) {
    DISPLAY_PARSES.take()
}

impl<'a> DisplaySelection<'a> {
    fn sources(&self) -> Sources<'_> {
        Sources {
            paths: self.paths,
            prefix: self.prefix,
            files: self.files,
            test_features: self.test_features,
        }
    }

    /// The exact source and destination paths this selection admits, for the store to
    /// filter on before it decodes a row (#1743). Globs and the prefix stay in
    /// [`Self::source_filter`].
    pub(crate) fn reference_paths(&self) -> crate::store::mcp_read::ReferencePaths<'a> {
        crate::store::mcp_read::ReferencePaths {
            sources: self.files,
            destinations: self.destinations,
        }
    }

    pub(crate) fn source_filter<F: FnMut() -> Result<()>>(
        &self,
        check: &mut F,
    ) -> Result<impl Fn(&DocumentKey, &DocumentKey) -> bool + use<'a, F>> {
        let globs = path_globs(self.paths, check)?;
        let sources = Sources {
            paths: self.paths,
            prefix: self.prefix,
            files: self.files,
            test_features: self.test_features,
        };
        let destinations = self.destinations;
        Ok(move |source: &DocumentKey, target: &DocumentKey| {
            sources.selects(&globs, &source.path)
                && destinations.is_none_or(|paths| paths.contains(&target.path))
        })
    }
}

pub(crate) fn project_display(
    snapshot: &Snapshot,
    selection: &DisplaySelection<'_>,
    rows: Vec<McpProducerReference>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Projection> {
    let request = parallel_check::RequestCheck::new(check);
    let workers = crate::parallel::default_workers().clamp(1, crate::parallel::MAX_WORKERS);
    let result = resolve(
        snapshot,
        selection.sources(),
        MAX_SAMPLE_LIMIT,
        workers,
        &request,
    );
    let base = request.result(result)?;
    let documents: BTreeMap<_, _> = snapshot
        .documents
        .iter()
        .map(|doc| (&doc.key, doc))
        .collect();
    base.select_display(
        selection,
        rows,
        &mut DisplayDocuments::new(false),
        |key| {
            documents
                .get(key)
                .copied()
                .context("store_unavailable: reference display document absent")
        },
        check,
    )
}

impl Sources<'_> {
    fn all() -> Self {
        Sources {
            paths: &[],
            prefix: None,
            files: None,
            test_features: &[],
        }
    }

    fn selects(&self, globs: &globset::GlobSet, path: &str) -> bool {
        (self.paths.is_empty() || globs.is_match(path)) && self.under(path)
    }

    /// Whether `path` lies under the prefix and in the files (always, without them).
    fn under(&self, path: &str) -> bool {
        self.prefix.is_none_or(|prefix| {
            path.strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
        }) && self.files.is_none_or(|files| files.contains(path))
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn project_with_workers(
    snapshot: &Snapshot,
    paths: &[String],
    sample_limit: usize,
    workers: usize,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Projection> {
    project_configured(
        snapshot,
        Sources {
            paths,
            prefix: None,
            files: None,
            test_features: &[],
        },
        sample_limit,
        workers,
        check,
    )
    .map(|(projection, _)| projection)
}

/// The most sites a reference read may sample per edge.
pub const MAX_SAMPLE_LIMIT: usize = 50;

/// Resolve every document of `snapshot` for later selection by any paths and sample limit.
pub fn resolve_all(
    snapshot: &Snapshot,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<ReferenceBase> {
    Ok(resolve_all_keeping(snapshot, None, None, check)?.0)
}

/// [`resolve_all`], also keeping its syntax for a later build when `versions` gives each
/// snapshot document's stored version (#1315).
pub(crate) fn resolve_all_keeping(
    snapshot: &Snapshot,
    versions: Option<&[String]>,
    progress: Option<&(dyn Fn(usize) + Sync)>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<(ReferenceBase, Option<incremental::KeptSyntax>)> {
    let request = parallel_check::RequestCheck::new(check).reporting(progress);
    let workers = crate::parallel::default_workers().clamp(1, crate::parallel::MAX_WORKERS);
    let result = resolve_keeping(
        snapshot,
        Sources::all(),
        MAX_SAMPLE_LIMIT,
        workers,
        versions,
        &request,
    );
    request.result(result)
}

fn project_configured(
    snapshot: &Snapshot,
    sources: Sources<'_>,
    sample_limit: usize,
    workers: usize,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<(Projection, usize)> {
    let request = parallel_check::RequestCheck::new(check);
    let workers = workers.clamp(1, crate::parallel::MAX_WORKERS);
    let result = resolve(snapshot, sources, sample_limit, workers, &request).and_then(|base| {
        let projection = base.select_inner(
            sources,
            sample_limit,
            SiteRules::default(),
            &mut request.worker(),
        )?;
        Ok((projection, base.work_used))
    });
    request.result(result)
}

fn path_globs(
    paths: &[String],
    check: &mut impl FnMut() -> Result<()>,
) -> Result<globset::GlobSet> {
    let mut globs = globset::GlobSetBuilder::new();
    for path in paths {
        check()?;
        ensure!(
            valid_path_glob(path),
            "invalid_request: reference path glob"
        );
        globs.add(
            globset::GlobBuilder::new(path)
                .literal_separator(true)
                .backslash_escape(false)
                .build()
                .context("invalid_request: reference path glob")?,
        );
    }
    Ok(globs.build()?)
}

fn resolve(
    snapshot: &Snapshot,
    sources: Sources<'_>,
    sample_limit: usize,
    workers: usize,
    request: &parallel_check::RequestCheck<'_>,
) -> Result<ReferenceBase> {
    Ok(resolve_keeping(snapshot, sources, sample_limit, workers, None, request)?.0)
}

/// [`resolve`], also keeping its syntax for a later build when `keep` gives each snapshot
/// document's stored version (#1315).
fn resolve_keeping(
    snapshot: &Snapshot,
    sources: Sources<'_>,
    sample_limit: usize,
    workers: usize,
    keep: Option<&[String]>,
    request: &parallel_check::RequestCheck<'_>,
) -> Result<(ReferenceBase, Option<incremental::KeptSyntax>)> {
    let check = &mut request.worker();
    ensure!(
        (1..=MAX_SAMPLE_LIMIT).contains(&sample_limit),
        "invalid_request: reference sample limit"
    );
    let globs = path_globs(sources.paths, check)?;
    let Admitted {
        docs,
        sorted,
        identities,
        modules,
        document_map,
        total_bytes,
    } = admit_snapshot(snapshot, check)?;
    let parse = |doc: &DocumentInput| -> Result<(Tree, Option<syntax_bounds::SyntaxGap>)> {
        let check = &mut request.worker();
        let (tree, unread) = syntax(doc, snapshot.unparsed.contains(&doc.key), check)?;
        let gap = if unread {
            Some(syntax_bounds::SyntaxGap::past_parse_work(
                doc.file.text.len(),
            ))
        } else {
            syntax_bounds::scan(tree.root_node(), check)?
        };
        request.step();
        Ok((tree, gap))
    };
    let lanes = lanes(&docs, |_| true);
    // Parsing is unbudgeted, so one pass over every document keeps all workers busy. A read
    // whose syntax would not fit at once parses in lanes, and prepares each selected source
    // while its lane holds its tree (#1321).
    let (trees, gaps): (Vec<_>, Vec<_>) = if lanes.len() == 1 {
        map_all(&docs, workers, request, |doc| parse(doc))?
            .into_iter()
            .unzip()
    } else {
        (Vec::new(), vec![None; docs.len()])
    };
    let mut gaps = gaps;
    let selected: Vec<_> = docs
        .iter()
        .enumerate()
        .filter_map(|(i, doc)| {
            // A document with no evidence has no sites either: only `partialFiles` names it.
            (sources.selects(&globs, &doc.key.path)
                && !snapshot.evidence_gaps.contains_key(&doc.key))
            .then_some(i)
        })
        .collect();
    let limit = work::reference_limit(docs.len(), total_bytes);
    let rust_source = RustSource::Fresh {
        keep: keep.is_some(),
    };
    let mut trees = trees;
    let mut is_selected = vec![false; docs.len()];
    for &i in &selected {
        is_selected[i] = true;
    }
    let early: Early = (0..docs.len())
        .map(|_| std::sync::Mutex::new(None))
        .collect();
    let built = if lanes.len() == 1 {
        let read = ReadContext {
            snapshot,
            docs: &docs,
            trees: &trees,
            document_map: &document_map,
            selected: &selected,
            sample_limit,
            workers,
            request,
        };
        build_catalogs(read, limit, rust_source, check)?
    } else {
        let read = ReadContext {
            snapshot,
            docs: &docs,
            trees: &[],
            document_map: &document_map,
            selected: &selected,
            sample_limit,
            workers,
            request,
        };
        let (built, placeholders) = catalogs_in_lanes(
            read,
            &lanes,
            limit,
            rust_source,
            &|i| parse(docs[i]).map(Some),
            Some(&|i, tree| {
                if is_selected[i] {
                    *early[i].lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(prepare_file(i, docs[i], tree, limit, &mut request.worker()));
                }
            }),
            &|_| false,
            &mut gaps,
            check,
        )?;
        trees = placeholders;
        built
    };
    let (mut catalogs, prepared) = built.context("store_unavailable: fresh Rust catalog")?;
    // Every snapshot document feeds resolution, so path filters do not narrow this list.
    let partial_files: Vec<_> = docs
        .iter()
        .zip(&gaps)
        .filter_map(|(doc, gap)| {
            snapshot
                .evidence_gaps
                .get(&doc.key)
                .map(|&reason| syntax_bounds::SyntaxGap::module_only(reason, doc.file.text.len()))
                .as_ref()
                .or(gap.as_ref())
                .map(|gap| gap.file(&doc.key))
        })
        .collect();
    let read = ReadContext {
        snapshot,
        docs: &docs,
        trees: &trees,
        document_map: &document_map,
        selected: &selected,
        sample_limit,
        workers,
        request,
    };
    let kept = keep
        .zip(prepared)
        .map(|(versions, rust)| {
            incremental::KeptSyntax::new(snapshot, &docs, &sorted, versions, gaps.clone(), rust)
        })
        .transpose()?;
    let rust_catalog_digest = catalogs.rust.digest();
    let python_catalog_digest = catalogs.python.digest();
    let javascript_catalog_digest = javascript::digest(catalogs.javascript.as_ref());
    let java_catalog_digest = catalogs.java.digest();
    let (declared, producers) = declared_targets(&docs, &mut catalogs.rust_execution.work, check)?;
    let locate = |document: usize, sid: &str| {
        sorted
            .get(document)
            .copied()
            .filter(|&index| declared.contains(&(index, sid)))
    };
    let SelectedReferences {
        sources,
        external_packages,
        facts: source_facts,
    } = if lanes.len() == 1 {
        selected_references(read, &mut catalogs, &locate, None, check)?
    } else {
        let read = ReadContext {
            snapshot,
            docs: &docs,
            trees: &[],
            document_map: &document_map,
            selected: &selected,
            sample_limit,
            workers,
            request,
        };
        selected_references(
            read,
            &mut catalogs,
            &locate,
            Some((&mut trees, &early)),
            check,
        )?
    };
    request.steps_done(docs.len());
    external_packages.validate(&sources)?;
    drop_trees(trees, workers);
    let rust_crates = Arc::new(RustCrates::new(&catalogs, &docs));
    let base = ReferenceBase {
        pin: snapshot.pin,
        partial_files,
        identities,
        modules,
        sources,
        external_packages,
        rust_catalog_digest,
        python_catalog_digest,
        javascript_catalog_digest,
        java_catalog_digest,
        source_facts,
        rust_crates,
        producers,
        document_status: docs
            .iter()
            .filter_map(|doc| doc.semantic.projection.as_ref())
            .fold([0; 3], |mut counts, projection| {
                use crate::model::SemanticStatus;
                counts[match projection.semantic_status {
                    SemanticStatus::OlderBasis => 0,
                    SemanticStatus::CatchingUp => 1,
                    SemanticStatus::NeedsReimport => 2,
                }] += 1;
                counts
            }),
        sample_limit,
        work_used: catalogs.rust_execution.work.used,
    };
    Ok((base, kept))
}

/// What `admit_snapshot` hands the rest of a read.
struct Admitted<'a> {
    /// The snapshot's documents in key order: every later index is a position here.
    docs: Vec<&'a DocumentInput>,
    /// The sorted position of each snapshot document.
    sorted: Vec<usize>,
    identities: Vec<Identity>,
    modules: Vec<Value>,
    document_map: BTreeMap<DocumentKey, usize>,
    /// The bytes of every manifest, the root tsconfig and every document.
    total_bytes: usize,
}

/// What the stages of one read share: the snapshot, its admitted documents with their trees,
/// the selected sources and the request.
#[derive(Clone, Copy)]
struct ReadContext<'a, 'r> {
    snapshot: &'a Snapshot,
    docs: &'a [&'a DocumentInput],
    trees: &'a [Tree],
    document_map: &'a BTreeMap<DocumentKey, usize>,
    selected: &'a [usize],
    sample_limit: usize,
    workers: usize,
    request: &'a parallel_check::RequestCheck<'r>,
}

/// The language catalogs and transient Rust state of one read.
struct Catalogs {
    rust: rust::Catalog,
    rust_execution: rust::RustExecution,
    packages: external::RustPackages,
    java: Box<java::Catalog>,
    python: Box<python::Catalog>,
    javascript: Option<javascript::Catalog>,
    /// By sorted document, whether its syntax was parsed: `None` when every document was.
    /// A kept Rust catalog spares clean Rust documents (#1315).
    parsed: Option<Vec<bool>>,
    /// Sources whose tree is parsed only if their resolution reads it (#1321).
    lazy: BTreeMap<usize, LazySyntax>,
}

/// A source's syntax, parsed on first use (#1321): the same bounded parse as [`syntax`].
pub(crate) struct LazySyntax {
    key: DocumentKey,
    text: String,
    unparsed: bool,
    tree: std::sync::OnceLock<Tree>,
}

impl LazySyntax {
    fn of(doc: &DocumentInput, unparsed: bool) -> Self {
        Self {
            key: doc.key.clone(),
            text: doc.file.text.clone(),
            unparsed,
            tree: std::sync::OnceLock::new(),
        }
    }

    pub(super) fn tree(&self, check: &mut impl FnMut() -> Result<()>) -> Result<&Tree> {
        if let Some(tree) = self.tree.get() {
            return Ok(tree);
        }
        let tree = if self.unparsed {
            None
        } else {
            syntax_bounds::parse_stored(
                &self.key.language,
                &grammar(&self.key)?,
                &self.text,
                "bounded_work: reference parser stopped",
                check,
            )?
        };
        let tree = tree.unwrap_or_else(|| syntax_bounds::unread_tree(&self.text));
        Ok(self.tree.get_or_init(|| tree))
    }
}

/// Admission: the documents in key order, each with one file module and within the byte
/// budgets, after the manifests and the root tsconfig.
fn admit_snapshot<'a>(
    snapshot: &'a Snapshot,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Admitted<'a>> {
    let mut order: Vec<usize> = (0..snapshot.documents.len()).collect();
    order.sort_by(|&a, &b| snapshot.documents[a].key.cmp(&snapshot.documents[b].key));
    let docs: Vec<_> = order.iter().map(|&i| &snapshot.documents[i]).collect();
    // The sorted position of each snapshot document: semantic targets name the latter.
    let mut sorted = vec![0; order.len()];
    for (position, &i) in order.iter().enumerate() {
        sorted[i] = position;
    }
    let mut identities = Vec::new();
    let mut modules = Vec::new();
    let mut total_bytes = 0usize;
    let mut document_map = BTreeMap::new();
    for manifest in &snapshot.manifests {
        check()?;
        let bytes = manifest.bytes.as_ref().map_or(0, Vec::len);
        total_bytes = total_bytes
            .checked_add(bytes)
            .context("bounded_work: reference bytes")?;
        // Nested manifests (#784) count toward the total only: the cap guards the root inputs.
        let root = !manifest.path.contains('/');
        ensure!(
            (!root || bytes <= SOURCE_BYTES) && total_bytes <= TOTAL_BYTES,
            "bounded_work: reference source bytes"
        );
    }
    if let Some(config) = &snapshot.root_tsconfig {
        check()?;
        total_bytes = total_bytes
            .checked_add(config.bytes.len())
            .context("bounded_work: reference bytes")?;
        ensure!(
            config.bytes.len() <= SOURCE_BYTES && total_bytes <= TOTAL_BYTES,
            "bounded_work: reference source bytes"
        );
    }
    for (i, doc) in docs.iter().enumerate() {
        check()?;
        ensure!(
            doc.key.path == doc.file.path && doc.key.language == doc.file.language,
            "store_unavailable: reference document identity"
        );
        ensure!(
            document_map.insert(doc.key.clone(), i).is_none(),
            "store_unavailable: duplicate reference document"
        );
        let roots: Vec<_> = doc
            .declarations
            .iter()
            .filter(|d| d.kind == "module" && d.ancestors.is_empty())
            .collect();
        ensure!(roots.len() == 1, "store_unavailable: reference file module");
        let root = roots[0];
        let identity = Identity {
            source_set_id: doc.key.source_set_id.clone(),
            language: doc.key.language.clone(),
            path: doc.key.path.clone(),
            sid: root.syntax_id.clone(),
        };
        modules.push(json!({"identity":identity,"revisionId":root.revision_id,
            "contentHash":doc.file.hash,"provenanceId":root.provenance_id}));
        identities.push(identity);
        total_bytes = total_bytes
            .checked_add(doc.file.text.len())
            .context("bounded_work: reference bytes")?;
        ensure!(
            // A document the snapshot never parses (#1300, #1321) is not a parse input.
            (doc.file.text.len() <= SOURCE_BYTES || snapshot.unparsed.contains(&doc.key))
                && total_bytes <= TOTAL_BYTES,
            "bounded_work: reference source bytes"
        );
    }
    Ok(Admitted {
        docs,
        sorted,
        identities,
        modules,
        document_map,
        total_bytes,
    })
}

/// Where a read's Rust catalog comes from (#1315).
#[derive(Clone, Copy)]
enum RustSource<'k> {
    /// Every Rust file; `keep` also returns the first half for a later build.
    Fresh { keep: bool },
    /// A kept first half, with the files `changed` built again from their new syntax. Only
    /// their trees are read; `parsed` says which documents have one.
    Kept {
        prepared: &'k rust::kept::Prepared,
        changed: &'k BTreeSet<usize>,
        parsed: &'k [bool],
    },
}

/// The four catalogs, each built under its own count of the limit; the counts are then
/// admitted in catalog order into the one budget the Rust execution state keeps. With a kept
/// Rust catalog that cannot take the change, `None`: the caller builds afresh.
fn build_catalogs(
    read: ReadContext<'_, '_>,
    limit: usize,
    rust_source: RustSource<'_>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<BuiltCatalogs> {
    let jobs = map_batch(&CATALOGS, read.workers, read.request, |&language| {
        build_catalog(language, read, limit, rust_source)
    })?;
    admit_catalogs(jobs, limit, rust_source, check)
}

/// Built catalogs and the kept Rust half, or `None` for a kept Rust catalog that declined.
type BuiltCatalogs = Option<(Catalogs, Option<rust::kept::Prepared>)>;

/// The catalogs in admission order: Rust, Java, Python, then JavaScript and TypeScript.
const CATALOGS: [u8; 4] = [0, 1, 2, 3];

/// The catalog that reads a language's syntax.
fn catalog_of(language: &str) -> u8 {
    match language {
        "rust" => 0,
        "java" => 1,
        "python" => 2,
        _ => 3,
    }
}

/// One catalog under its own count of the limit. It reads only its own language's trees.
fn build_catalog(
    language: u8,
    read: ReadContext<'_, '_>,
    limit: usize,
    rust_source: RustSource<'_>,
) -> Result<(CatalogJob, usize)> {
    let ReadContext {
        snapshot,
        docs,
        trees,
        document_map,
        selected,
        workers,
        request,
        ..
    } = read;
    let mut check = request.worker();
    let mut work = Work::new(limit);
    let catalog = match language {
        0 => {
            let workspace =
                cargo_workspace::Workspace::new(&snapshot.manifests, &mut work, &mut check)?;
            let packages = external::RustPackages::new(
                &snapshot.manifests,
                &workspace,
                &mut work,
                &mut check,
            )?;
            // #1271: each crate root's Cargo path dependencies, sites at an indexed root.
            let indexed = |source_set: &str, path: &str| {
                document_map.contains_key(&DocumentKey {
                    source_set_id: source_set.to_owned(),
                    language: "rust".into(),
                    path: path.to_owned(),
                })
            };
            let path_dependencies =
                workspace.path_dependencies(&snapshot.manifests, indexed, &mut work, &mut check)?;
            let packages = packages.with_path_dependencies(path_dependencies);
            let (prepared, execution) = match rust_source {
                RustSource::Fresh { .. } => {
                    rust::kept::Prepared::build(docs, trees, &workspace, work, &mut check)?
                }
                RustSource::Kept {
                    prepared, changed, ..
                } => match prepared.replace(docs, trees, changed, &workspace, work, &mut check)? {
                    Some(replaced) => replaced,
                    None => return Ok((CatalogJob::Declined, 0)),
                },
            };
            let keep = !matches!(rust_source, RustSource::Fresh { keep: false });
            let (catalog, kept) = if keep {
                let catalog = prepared.finish(
                    docs,
                    document_map,
                    &workspace,
                    &packages,
                    execution,
                    &mut check,
                )?;
                (catalog, Some(prepared))
            } else {
                let catalog = prepared.finish_owned(
                    docs,
                    document_map,
                    &workspace,
                    &packages,
                    execution,
                    &mut check,
                )?;
                (catalog, None)
            };
            let used = catalog.1.work.used;
            return Ok((CatalogJob::Rust(Box::new((catalog, packages, kept))), used));
        }
        1 => CatalogJob::Java(Box::new(java::Catalog::new(
            docs, trees, selected, &mut work, &mut check,
        )?)),
        2 => CatalogJob::Python(Box::new(python::Catalog::new(
            docs,
            trees,
            &snapshot.manifests,
            selected,
            &mut work,
            &mut check,
        )?)),
        3 => {
            let catalog = if selected
                .iter()
                .any(|&i| script_family(&docs[i].key.language))
            {
                let workspaces =
                    js_workspace::Workspaces::new(&snapshot.manifests, &mut work, &mut check)?;
                let packages = external::JavascriptPackages::new(
                    &snapshot.manifests,
                    &workspaces,
                    &mut work,
                    &mut check,
                )?;
                Some(javascript::Catalog::new(
                    docs,
                    trees,
                    document_map,
                    selected,
                    &packages,
                    &workspaces,
                    snapshot.root_tsconfig.as_ref(),
                    &snapshot.specifiers,
                    &mut work,
                    request,
                    workers,
                )?)
            } else {
                None
            };
            CatalogJob::Javascript(Box::new(catalog))
        }
        _ => unreachable!(),
    };
    Ok((catalog, work.used))
}

/// The four built catalogs, in catalog order, admitted into one budget.
fn admit_catalogs(
    jobs: Vec<(CatalogJob, usize)>,
    limit: usize,
    rust_source: RustSource<'_>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<BuiltCatalogs> {
    let mut work = Work::new(limit);
    let mut catalogs = jobs.into_iter();
    let mut admit = |(catalog, used)| -> Result<CatalogJob> {
        merge_work(&mut work, used, check)?;
        Ok(catalog)
    };
    let rust_job = match catalogs.next().expect("Rust catalog") {
        (CatalogJob::Declined, _) => return Ok(None),
        job => admit(job)?,
    };
    let CatalogJob::Rust(rust_job) = rust_job else {
        unreachable!()
    };
    let ((rust, mut rust_execution), packages, kept) = *rust_job;
    let CatalogJob::Java(java) = admit(catalogs.next().expect("Java catalog"))? else {
        unreachable!()
    };
    let CatalogJob::Python(python) = admit(catalogs.next().expect("Python catalog"))? else {
        unreachable!()
    };
    let CatalogJob::Javascript(javascript) = admit(catalogs.next().expect("JavaScript catalog"))?
    else {
        unreachable!()
    };
    let javascript = *javascript;
    rust_execution.work = work;
    let parsed = match rust_source {
        RustSource::Kept { parsed, .. } => Some(parsed.to_vec()),
        RustSource::Fresh { .. } => None,
    };
    Ok(Some((
        Catalogs {
            rust,
            rust_execution,
            packages,
            java,
            python,
            javascript,
            parsed,
            lazy: BTreeMap::new(),
        },
        kept,
    )))
}

/// The source bytes a read parses at once (#1321). Syntax trees take about 60 bytes per
/// source byte, so a read past this parses each language's catalog in its own lane rather
/// than holding every tree at once.
const LANE_SOURCE_BYTES: usize = 8 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    static TEST_LANE_SOURCE_BYTES: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
}

/// The lane bytes a read on this thread uses: [`LANE_SOURCE_BYTES`], or a test's own.
fn lane_source_bytes() -> usize {
    #[cfg(test)]
    if let Some(bytes) = TEST_LANE_SOURCE_BYTES.get() {
        return bytes;
    }
    LANE_SOURCE_BYTES
}

/// Sets this thread's lane bytes until the guard drops.
#[cfg(test)]
fn set_lane_source_bytes_for_tests(bytes: usize) -> impl Drop {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_LANE_SOURCE_BYTES.set(None);
        }
    }
    TEST_LANE_SOURCE_BYTES.set(Some(bytes));
    Reset
}

/// The catalogs whose syntax a read holds together (#1321): every catalog at once when the
/// documents it parses fit [`lane_source_bytes`], else consecutive catalogs while they fit,
/// one at least.
fn lanes(docs: &[&DocumentInput], parsed: impl Fn(usize) -> bool) -> Vec<Vec<u8>> {
    let mut bytes = [0usize; 4];
    for (i, doc) in docs.iter().enumerate() {
        if parsed(i) {
            let catalog = usize::from(catalog_of(&doc.key.language));
            bytes[catalog] = bytes[catalog].saturating_add(doc.file.text.len());
        }
    }
    let budget = lane_source_bytes();
    if bytes.iter().fold(0usize, |sum, b| sum.saturating_add(*b)) <= budget {
        return vec![CATALOGS.to_vec()];
    }
    let mut lanes: Vec<Vec<u8>> = Vec::new();
    let mut held = 0usize;
    for catalog in CATALOGS {
        let size = bytes[usize::from(catalog)];
        match lanes.last_mut() {
            Some(lane) if held.saturating_add(size) <= budget => {
                lane.push(catalog);
                held += size;
            }
            _ => {
                lanes.push(vec![catalog]);
                held = size;
            }
        }
    }
    lanes
}

/// What a lane does with each document's tree while its catalogs are built (#1321).
type LanePrepare<'p> = dyn Fn(usize, &Tree) + Sync + 'p;

/// Parse and build the catalogs lane by lane (#1321), each lane's syntax dropped once its
/// catalogs are built, except the trees `keep` names. Returns the catalogs (or `None` for a
/// declined kept Rust catalog), every document's tree (a placeholder unless kept) and gap.
#[allow(clippy::too_many_arguments)]
fn catalogs_in_lanes(
    read: ReadContext<'_, '_>,
    lanes: &[Vec<u8>],
    limit: usize,
    rust_source: RustSource<'_>,
    parse: &(dyn Fn(usize) -> Result<Option<(Tree, Option<syntax_bounds::SyntaxGap>)>> + Sync),
    prepare: Option<&LanePrepare<'_>>,
    keep: &(dyn Fn(usize) -> bool + Sync),
    gaps: &mut [Option<syntax_bounds::SyntaxGap>],
    check: &mut impl FnMut() -> Result<()>,
) -> Result<(BuiltCatalogs, Vec<Tree>)> {
    let docs = read.docs;
    let placeholder = syntax_bounds::unread_tree("");
    let mut kept: Vec<Tree> = vec![placeholder.clone(); docs.len()];
    let mut jobs: Vec<Option<(CatalogJob, usize)>> = (0..4).map(|_| None).collect();
    for lane in lanes {
        let members: Vec<usize> = (0..docs.len())
            .filter(|&i| lane.contains(&catalog_of(&docs[i].key.language)))
            .collect();
        let parsed = map_all(&members, read.workers, read.request, |&i| parse(i))?;
        let mut trees = vec![placeholder.clone(); docs.len()];
        for (&i, parsed) in members.iter().zip(parsed) {
            if let Some((tree, gap)) = parsed {
                trees[i] = tree;
                gaps[i] = gap;
            }
        }
        // A lane's catalogs are built while its sources are prepared: both only read its
        // trees, and a catalog build leaves most workers idle.
        let built = std::thread::scope(|scope| {
            let trees = &trees;
            let members = &members;
            let preparing = prepare.map(|prepare| {
                scope.spawn(move || {
                    crate::parallel::map_ordered(
                        members,
                        read.workers,
                        &read.request.stopped,
                        |_, &i| prepare(i, &trees[i]),
                    );
                })
            });
            let built = map_batch(lane, read.workers, read.request, |&language| {
                build_catalog(language, ReadContext { trees, ..read }, limit, rust_source)
            });
            if let Some(preparing) = preparing {
                preparing
                    .join()
                    .map_err(|_| anyhow::anyhow!("store_unavailable: reference preparation"))?;
            }
            built
        })?;
        for (&language, job) in lane.iter().zip(built) {
            jobs[usize::from(language)] = Some(job);
        }
        for &i in &members {
            if keep(i) {
                std::mem::swap(&mut kept[i], &mut trees[i]);
            }
        }
        drop_trees(trees, read.workers);
        if matches!(jobs[0], Some((CatalogJob::Declined, _))) {
            break;
        }
    }
    if matches!(jobs[0], Some((CatalogJob::Declined, _))) {
        return Ok((None, kept));
    }
    let jobs = jobs
        .into_iter()
        .map(|job| job.context("store_unavailable: reference catalog lane"))
        .collect::<Result<Vec<_>>>()?;
    Ok((admit_catalogs(jobs, limit, rust_source, check)?, kept))
}

/// Every declaration of the snapshot, by sorted document and syntax ID.
type Declared<'a> = BTreeSet<(usize, &'a str)>;

/// The declarations a semantic binding may target, and the selected producer of each
/// language. Without a producer nothing is declared and nothing is charged.
fn declared_targets<'a>(
    docs: &[&'a DocumentInput],
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<(Declared<'a>, BTreeMap<String, String>)> {
    // Exact internal targets of semantic bindings: every declaration of the snapshot by
    // document, so a binding whose target is not in this snapshot is not used (#523).
    let mut declared: BTreeSet<(usize, &str)> = BTreeSet::new();
    let mut producers: BTreeMap<String, String> = BTreeMap::new();
    for doc in docs {
        if let Some(producer) = &doc.semantic.producer_id {
            producers.insert(doc.key.language.clone(), producer.clone());
        }
    }
    if !producers.is_empty() {
        for (index, doc) in docs.iter().enumerate() {
            for declaration in &doc.declarations {
                owner_step(work, check)?;
                declared.insert((index, declaration.syntax_id.as_str()));
            }
        }
    }
    Ok((declared, producers))
}

struct SelectedReferences {
    sources: Vec<Option<Arc<SourceReferences>>>,
    external_packages: ExternalPackageTable,
    facts: Vec<SourceFacts>,
}

struct CompletedFile {
    source: usize,
    found: SourceReferences,
    packages: SourcePackageDescriptors,
    facts: SourceFacts,
}

/// The references of every selected source, in batches of one prepared file per worker,
/// each admitted in source order.
/// What a lane prepared of each selected source while its tree was held (#1321), under the
/// whole read's allowance, an upper bound of the one its batch later has.
type Early = Vec<std::sync::Mutex<Option<Result<PreparedFile>>>>;

fn selected_references(
    read: ReadContext<'_, '_>,
    catalogs: &mut Catalogs,
    locate: &impl Fn(usize, &str) -> Option<usize>,
    mut reparse: Option<(&mut Vec<Tree>, &Early)>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<SelectedReferences> {
    let ReadContext {
        snapshot,
        docs,
        trees,
        selected,
        workers,
        request,
        ..
    } = read;
    let mut sources: Vec<Option<Arc<SourceReferences>>> = Vec::new();
    sources.resize_with(docs.len(), || None);
    let mut external_packages = ExternalPackageTable::new(docs.len());
    let mut facts: Vec<SourceFacts> = (0..docs.len()).map(|_| SourceFacts::default()).collect();
    let mut site_count = 0usize;
    let mut target_documents: BTreeMap<usize, TargetDocument<'_>> = BTreeMap::new();
    for batch in selected.chunks(workers) {
        let remaining = catalogs.rust_execution.work.remaining();
        let (prepared, batch_trees) = match reparse.as_mut() {
            None => (
                map_batch(batch, workers, request, |&source| {
                    prepare_file(
                        source,
                        docs[source],
                        &trees[source],
                        remaining,
                        &mut request.worker(),
                    )
                })?,
                None,
            ),
            // With syntax parsed in lanes (#1321), a source prepared there within this
            // batch's own allowance is exactly the one that allowance gives, and its tree is
            // parsed again only if its resolution reads it. Any other batch parses and
            // prepares again under its own allowance.
            Some((held, early)) => {
                let taken: Vec<_> = batch
                    .iter()
                    .map(|&source| {
                        early[source]
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                    })
                    .collect();
                if taken
                    .iter()
                    .all(|file| matches!(file, Some(Ok(file)) if file.work.used <= remaining))
                {
                    let mut prepared = Vec::with_capacity(taken.len());
                    for file in taken {
                        let mut file = file.expect("prepared early").expect("prepared early");
                        file.work.limit = remaining;
                        let doc = docs[file.source];
                        if doc.key.language == "rust" {
                            catalogs.lazy.insert(
                                file.source,
                                LazySyntax::of(doc, snapshot.unparsed.contains(&doc.key)),
                            );
                        }
                        prepared.push(file);
                    }
                    (prepared, Some(held.as_slice()))
                } else {
                    let parsed = map_batch(batch, workers, request, |&source| {
                        let check = &mut request.worker();
                        let doc = docs[source];
                        let (tree, _) = syntax(doc, snapshot.unparsed.contains(&doc.key), check)?;
                        let prepared = prepare_file(source, doc, &tree, remaining, check)?;
                        Ok((prepared, tree))
                    })?;
                    let mut prepared = Vec::with_capacity(parsed.len());
                    for (file, tree) in parsed {
                        held[file.source] = tree;
                        prepared.push(file);
                    }
                    (prepared, Some(held.as_slice()))
                }
            }
        };
        let read = ReadContext {
            trees: batch_trees.unwrap_or(trees),
            ..read
        };
        for prepared in prepared {
            let CompletedFile {
                source,
                found,
                packages,
                facts: source_facts,
            } = file_references(
                read,
                docs,
                catalogs,
                prepared,
                locate,
                &mut site_count,
                &mut target_documents,
                check,
            )?;
            ensure!(
                found.packages == external_packages.complete(source, packages),
                "store_unavailable: reference package completion"
            );
            sources[source] = Some(Arc::new(found));
            facts[source] = source_facts;
            request.step();
        }
        catalogs.lazy.clear();
        if let Some((held, _)) = reparse.as_mut() {
            let placeholder = syntax_bounds::unread_tree("");
            for &source in batch {
                held[source] = placeholder.clone();
            }
        }
    }
    Ok(SelectedReferences {
        sources,
        external_packages,
        facts,
    })
}

/// One prepared file's sites, in site order: each resolved structurally by its language's
/// catalog, then by its semantic binding, counted against the site limit and recorded.
#[allow(clippy::too_many_arguments)]
fn file_references<'a>(
    read: ReadContext<'_, '_>,
    target_docs: &[&'a DocumentInput],
    catalogs: &mut Catalogs,
    prepared: PreparedFile,
    locate: &impl Fn(usize, &str) -> Option<usize>,
    site_count: &mut usize,
    target_documents: &mut BTreeMap<usize, TargetDocument<'a>>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<CompletedFile> {
    let ReadContext {
        docs,
        sample_limit,
        request,
        ..
    } = read;
    let PreparedFile {
        source,
        work,
        sites,
    } = prepared;
    let doc = docs[source];
    // #1271: a crate root's Cargo path dependencies are sites of its own, after its syntax.
    let mut sites = sites;
    if doc.key.language == "rust" {
        let dependencies = catalogs
            .packages
            .path_dependencies(&doc.key.source_set_id, &doc.key.path);
        if !dependencies.is_empty() {
            sites.extend(cargo_sites(doc, dependencies, check)?);
        }
    }
    #[cfg(feature = "test-support")]
    crate::architecture_core::architecture_execution_event(
        crate::architecture_core::ArchitectureExecutionEvent::ReferenceInvocation,
        &doc.key,
    )?;
    request.check()?;
    let (before_work, before_sites) = (catalogs.rust_execution.work.used, *site_count);
    let mut plan = charge_plan::ChargePlanBuilder::new(work.used);
    let mut endpoints = incremental::semantic_endpoints(read, source)?;
    // Only a projected source reads its semantic endpoints' eligibility (#934, #1310).
    let eligibility: Arc<[u32]> = if doc.semantic.projection.is_some() {
        endpoints
            .iter()
            .map(|&endpoint| u32::try_from(endpoint))
            .collect::<std::result::Result<_, _>>()?
    } else {
        Arc::default()
    };
    merge_work(&mut catalogs.rust_execution.work, work.used, check)?;
    let mut found = SourceReferences {
        projection: doc.semantic.projection.clone(),
        reading: None,
        edges: BTreeMap::new(),
        unresolved: Vec::new(),
        unresolved_owners: BTreeMap::new(),
        proof: BTreeSet::new(),
        packages: BTreeSet::new(),
        coverage: BTreeMap::new(),
        mapped: 0,
        semantic: 0,
        reexports: BTreeMap::new(),
        globs: BTreeMap::new(),
        proofs: Vec::new(),
    };
    let mut source_packages = SourcePackageDescriptors::new();
    // Whether a site carries semantic metadata, which a later core rebases (#1310).
    let mut materialized = false;
    // The target syntax IDs of this source's call facts (#1266), each allocated once.
    let mut interned: BTreeMap<String, Arc<str>> = BTreeMap::new();
    let mut resolutions = incremental::ResolutionDigest::default();
    for (
        ordinal,
        PreparedSite {
            raw,
            mut site,
            anchor,
        },
    ) in sites.into_iter().enumerate()
    {
        check()?;
        site.ordinal = ordinal;
        let anchor = anchor.map(|index| &doc.semantic.anchors[index]);
        let historical = doc.semantic.projection.is_some();
        let mut charge = shared::ChargeSite {
            structural: shared::structural_charge(
                raw,
                historical && anchor.is_some(),
                site.owner_syntax_id.is_none(),
            ),
            semantic: anchor.map(shared::SemanticCharge::new).transpose()?,
            glob: None,
        };
        let mut charged = shared::resolve_charge_site(
            read,
            catalogs,
            source,
            &charge,
            &mut source_packages,
            locate,
            check,
        )?;
        resolutions.site(&charged);
        incremental::resolution_endpoints(&mut endpoints, &charged);
        charge.glob = charged.glob.take();
        plan.push(read, charge)?;
        if let Some(reexport) = charged
            .structural
            .as_mut()
            .and_then(|resolution| resolution.reexport.take())
        {
            record_reexport(&mut found, reexport, source, docs, check)?;
        }
        if let Some(glob) = charged
            .structural
            .as_mut()
            .and_then(|resolution| resolution.glob_reexport.take())
        {
            record_glob(&mut found, glob, docs, check)?;
        }
        // #1688: whether the structural resolution alone proves the same link, a fallback
        // when the semantic proof is not fresh.
        let structural_proof =
            completeness::structural_proves(charged.semantic.as_ref(), charged.structural.as_ref());
        let Some((resolution, semantic)) = charged.effective(source) else {
            continue;
        };
        if semantic {
            apply_semantic(
                &mut site,
                anchor.expect("semantic resolution has an anchor"),
            );
            materialized = true;
        }
        *site_count += 1;
        ensure!(
            *site_count <= site_limit(),
            "bounded_work: reference site count"
        );
        if let Some((target, sid)) = internal_target_charge(
            semantic,
            anchor.map(|a| &a.outcome),
            &resolution,
            locate,
            &mut catalogs.rust_execution.work,
            check,
        )? {
            let entry = target_documents
                .entry(target)
                .or_insert_with(|| TargetDocument::new(target_docs[target]));
            if let Some(&d) = entry.by_sid.get(sid.as_str()) {
                site.target = Some(ReferenceTarget {
                    syntax_id: sid.clone(),
                    display_key: display_key(d),
                    document: (*d.document).clone(),
                    lines: lines_of(&entry.newlines, d.range.start, d.range.end),
                });
                // One shared syntax ID per target declaration of this source.
                let sid = interned
                    .entry(sid.clone())
                    .or_insert_with(|| Arc::from(sid.as_str()))
                    .clone();
                site.target_declaration = Some((d.document.clone(), sid));
            }
        }
        if site.target.is_none() {
            site.target_reason = Some(target_reason(
                site.mapping == "structural",
                doc.semantic.producer_id.is_some(),
                anchor.map(|a| &a.outcome),
            ));
        }
        record_site(
            &mut found,
            site,
            resolution,
            structural_proof,
            sample_limit,
            &mut catalogs.rust_execution.work,
            check,
        )?;
    }
    found.packages = source_packages.keys().cloned().collect();
    found.shrink_to_fit();
    if materialized {
        found.reading.clone_from(&doc.semantic.reading);
    }
    Ok(CompletedFile {
        source,
        found,
        packages: source_packages,
        facts: SourceFacts {
            plan: Some(Arc::new(plan.finish())),
            work: catalogs.rust_execution.work.used - before_work,
            sites: *site_count - before_sites,
            endpoints: endpoints
                .into_iter()
                .map(u32::try_from)
                .collect::<std::result::Result<_, _>>()?,
            eligibility,
            resolutions: resolutions.finish(),
        },
    })
}

/// A Rust module's re-export into its source's (#1712): imports of one key join, each
/// adding its proved declarations and alias, or its chain cut, alongside the others'.
fn record_reexport(
    found: &mut SourceReferences,
    reexport: ReexportSite,
    source: usize,
    docs: &[&DocumentInput],
    check: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    let ReexportSite {
        suffix,
        alias,
        resolution,
    } = reexport;
    match resolution {
        ReexportResolution::Unproved => {}
        ReexportResolution::Bounded => found.reexports.entry(suffix).or_default().bounded = true,
        ReexportResolution::Proved(proved) => {
            let record = found.reexports.entry(suffix).or_default();
            for (document, sid) in proved {
                check()?;
                record
                    .declarations
                    .insert((docs[document].key.clone(), sid));
            }
            if let Some((start, end)) = alias {
                for declaration in &docs[source].declarations {
                    check()?;
                    if declaration.kind == "alias"
                        && declaration.range.start == start
                        && declaration.range.end == end
                    {
                        record.aliases.insert(declaration.syntax_id.clone());
                    }
                }
            }
        }
    }
    Ok(())
}

/// A Rust module's glob re-export into its source's (#1717): the globs of one module join,
/// so a source past the chain bound sits beside the proved ones. An unproved glob is not
/// kept.
fn record_glob(
    found: &mut SourceReferences,
    glob: GlobSite,
    docs: &[&DocumentInput],
    check: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    let GlobSite {
        suffix,
        named,
        resolution,
    } = glob;
    let sources = match resolution {
        GlobResolution::Unproved => return Ok(()),
        GlobResolution::Bounded => BTreeSet::from([GlobSource::Bounded]),
        GlobResolution::Modules(modules) => {
            let mut sources = BTreeSet::new();
            for (document, key) in modules {
                check()?;
                sources.insert(GlobSource::Module(docs[document].key.clone(), key));
            }
            sources
        }
    };
    let module = found.globs.entry(suffix).or_default();
    module.named.extend(named);
    module.sources.extend(sources);
    Ok(())
}

/// The Cargo `path` dependency sites of a crate root (#1271): one structural `import` site
/// an entry, owned by the file module, with the role of the entry's table. The manifest is
/// no document, so the site's range is `{0,0}`, it has no lines, and its spelling is the
/// entry's key as written: not a source position.
fn cargo_sites(
    doc: &DocumentInput,
    dependencies: &[cargo_workspace::PathDependency],
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<PreparedSite>> {
    let Some(index) = doc
        .declarations
        .iter()
        .position(|d| d.kind == "module" && d.ancestors.is_empty())
    else {
        return Ok(Vec::new());
    };
    let module = &doc.declarations[index];
    let range = crate::native_evidence::Range { start: 0, end: 0 };
    // These synthetic sites share one range; its lookup is charged to each site
    // only if the explain selects it, just like a source reference.
    let mut work = Work::new(usize::MAX);
    let ranges = RangeIndex::new(doc.declarations.iter().map(|d| &d.range), &mut work, check)?;
    let attribution = Attribution::at(doc, &ranges, Some(&range), &mut work, check)?;
    Ok(dependencies
        .iter()
        .map(|dependency| PreparedSite {
            raw: Some(RawSite {
                start: 0,
                end: 0,
                kind: rust::reach::CARGO_PATH,
                spelling: dependency.key.clone(),
                destination: dependency.library.clone().map(|path| vec![path]),
                namespace: None,
                attributed: None,
            }),
            site: Site {
                owner_syntax_id: Some(module.syntax_id.clone()),
                role: Some(if dependency.test {
                    "test"
                } else {
                    "production"
                }),
                range: range.clone(),
                lines: None,
                relation_kind: RelationKind::Import,
                spelling: dependency.key.clone(),
                call_id: None,
                caller: None,
                caller_reason: Some("syntax_only"),
                owner: Some(SiteOwner {
                    syntax_id: module.syntax_id.clone(),
                    name: None,
                    stable_lookup_key: None,
                }),
                target: None,
                target_reason: None,
                mapping: "structural",
                provenance_id: None,
                semantic_metadata: SemanticMetadata::default(),
                gates: Vec::new(),
                ordinal: 0,
                owner_index: u32::try_from(index).ok(),
                attribution,
                anonymous: false,
                target_declaration: None,
                // A Cargo path dependency reaches a native module, never an external
                // package: there is no path below a package root (#1270).
                item: None,
            },
            anchor: None,
        })
        .collect())
}

/// The lookup admission shared by output construction and compact charge replay.
fn internal_target_charge<'a>(
    semantic: bool,
    outcome: Option<&'a SemanticOutcome>,
    resolution: &SiteResolution,
    locate: &impl Fn(usize, &str) -> Option<usize>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Option<(usize, &'a String)>> {
    if let (true, Some(SemanticOutcome::Internal(document, sid))) = (semantic, outcome)
        && let Some(target) = locate(*document, sid)
        && resolution.targets.contains(&Target::Native(target))
    {
        owner_step(work, check)?;
        return Ok(Some((target, sid)));
    }
    Ok(None)
}

/// What a semantic binding makes of the site it resolves: the mapping, the provenance and
/// metadata of its anchor, no caller across a semantic boundary, and a call or type kind
/// for a plain reference.
fn apply_semantic(site: &mut Site, anchor: &SemanticAnchor) {
    site.mapping = "semantic";
    site.provenance_id = Some(anchor.provenance_id.clone());
    site.semantic_metadata = anchor.metadata.clone();
    if anchor.metadata.get("semanticBoundary").as_deref() == Some(&json!(true)) {
        site.caller = None;
        site.caller_reason = Some("semantic_boundary");
    }
    if site.relation_kind == RelationKind::Reference {
        if anchor.call_id.is_some() {
            site.relation_kind = RelationKind::Call;
        } else if anchor.type_role {
            site.relation_kind = RelationKind::Type;
        }
    }
}

/// One resolved site into its source's tallies: coverage by role and gates, the proof, and
/// per target the edge counts and a sample while the edge has room; an unresolved site is
/// kept with its reason.
#[allow(clippy::too_many_arguments)]
fn record_site(
    found: &mut SourceReferences,
    site: Site,
    resolution: SiteResolution,
    structural_proof: bool,
    sample_limit: usize,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    let role = site.role;
    let test = role == Some("test");
    let bound = site.mapping == "semantic";
    let semantic = bound && resolution.residual.is_none();
    let mapped = !resolution.targets.is_empty();
    found.proofs.push(completeness::SiteProof::of(
        &site,
        mapped,
        resolution.residual.is_some(),
        structural_proof,
    )?);
    let covered = found
        .coverage
        .entry((test, site.gates.clone()))
        .or_default();
    covered.sites += 1;
    covered.semantic += usize::from(semantic);
    covered.mapped += usize::from(mapped);
    covered.unresolved += usize::from(resolution.residual.is_some());
    found.semantic += usize::from(semantic);
    found.mapped += usize::from(mapped);
    found.proof.extend(resolution.proof);
    let mut item = resolution.item;
    for target in resolution.targets {
        owner_step(work, check)?;
        let native = matches!(target, Target::Native(_));
        let edge = found
            .edges
            .entry((target, test, site.gates.clone()))
            .or_default();
        edge.count += 1;
        edge.semantic += usize::from(bound);
        if native {
            edge.membership
                .push((u32::try_from(site.ordinal)?, semantic));
        }
        edge.kinds.add(site.relation_kind);
        edge.owners.record(site.attribution, site.relation_kind);
        // #1270: a site of a Rust package edge is tallied by the path it names; it carries
        // the edge's shared copy of that path.
        let mut site_item = None;
        let path_seen = match (native, item.take()) {
            (false, Some(path)) => {
                let key = match edge.paths.get_key_value(&path) {
                    Some((key, _)) => key.clone(),
                    None => Arc::new(path),
                };
                let tally = edge.paths.entry(key.clone()).or_default();
                tally.count += 1;
                tally.kinds.add(site.relation_kind);
                tally.owners.record(site.attribution, site.relation_kind);
                let seen = edge
                    .path_counts
                    .entry((key.clone(), site.relation_kind == RelationKind::Call))
                    .or_insert(0);
                *seen += 1;
                site_item = Some(key);
                Some(*seen)
            }
            _ => None,
        };
        // #1266: every call site of an edge to a module, for `within` access rules.
        if native && site.relation_kind == RelationKind::Call {
            edge.call_facts.push(CallFact {
                owner: site.owner_index,
                target: site.target_declaration.clone(),
                anonymous: site.anonymous,
                ordinal: u32::try_from(site.ordinal).unwrap_or(u32::MAX),
                attribution: site.attribution,
            });
        }
        let call = site.relation_kind == RelationKind::Call;
        // #1266: the first calls of each class key past the sample stay as witnesses.
        let key_seen = if native && call {
            let seen = edge
                .witness_counts
                .entry((
                    site.owner_index,
                    site.target_declaration.clone(),
                    site.anonymous,
                ))
                .or_insert(0);
            *seen += 1;
            Some(*seen)
        } else {
            None
        };
        let sample = if call {
            &mut edge.calls
        } else {
            &mut edge.others
        };
        let kept = |site: &Site| Site {
            item: site_item.clone(),
            ..site.clone()
        };
        if sample.len() < sample_limit {
            sample.push(kept(&site));
        } else if key_seen
            .or(path_seen)
            .is_some_and(|seen| seen <= sample_limit)
        {
            edge.witnesses.push(kept(&site));
        }
    }
    if let Some(reason) = resolution.residual {
        found
            .unresolved_owners
            .entry((test, site.gates.clone()))
            .or_default()
            .record(site.attribution, site.relation_kind);
        found.unresolved.push((site, reason));
    }
    Ok(())
}

/// Frees the syntax trees of a read.
fn drop_trees(trees: Vec<Tree>, workers: usize) {
    // Freeing every syntax tree is serial native work; spread it across workers.
    let trees: Vec<_> = trees
        .into_iter()
        .map(|tree| std::sync::Mutex::new(Some(tree)))
        .collect();
    crate::parallel::map_ordered(
        &trees,
        workers,
        &std::sync::atomic::AtomicBool::new(false),
        |_, tree| drop(tree.lock().unwrap_or_else(|e| e.into_inner()).take()),
    );
}

impl ReferenceBase {
    /// Append admitted occurrences to the already resolved sites. They never enter the
    /// structural anchor matcher or call classifier. Copy only the sources with new sites.
    pub(crate) fn select_display<D: std::borrow::Borrow<DocumentInput> + Sync>(
        &self,
        selection: &DisplaySelection<'_>,
        rows: Vec<McpProducerReference>,
        documents: &mut DisplayDocuments<D>,
        mut document: impl FnMut(&DocumentKey) -> Result<D>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Projection> {
        let mut display = BTreeMap::new();
        if !rows.is_empty() {
            ensure!(
                rows.len() <= site_limit(),
                "bounded_work: reference site count"
            );
            let mut identities = BTreeMap::new();
            for (index, identity) in self.identities.iter().enumerate() {
                check()?;
                identities.insert(
                    (
                        identity.source_set_id.as_str(),
                        identity.language.as_str(),
                        identity.path.as_str(),
                    ),
                    index,
                );
            }
            let index = |key: &DocumentKey| {
                identities
                    .get(&(
                        key.source_set_id.as_str(),
                        key.language.as_str(),
                        key.path.as_str(),
                    ))
                    .copied()
                    .context("store_unavailable: reference display identity absent")
            };
            let mut used = BTreeSet::new();
            let mut bytes = 0usize;
            for row in &rows {
                for key in [&row.fact.document, &row.fact.target_document] {
                    check()?;
                    if used.insert(key) {
                        documents.load(key, &mut document)?;
                        let length = documents.documents[key].input.borrow().file.text.len();
                        bytes = bytes.saturating_add(length);
                        ensure!(
                            bytes <= TOTAL_BYTES,
                            "bounded_work: reference display source bytes"
                        );
                    }
                }
                let source = documents.documents.get_mut(&row.fact.document);
                source.expect("loaded above").source = true;
            }
            let keys_later = documents.keys_later;
            let native: BTreeMap<_, _> = used
                .into_iter()
                .map(|key| (key, &documents.documents[key]))
                .collect();
            let declarations: BTreeMap<_, _> = native
                .iter()
                .map(|(&key, doc)| (key, TargetDocument::new(doc.input.borrow())))
                .collect();
            let mut work = Work::new(work::reference_limit(native.len(), bytes));
            // Each source document's syntax and lookup keys are pure per-document work, so
            // prepare them on the reference workers before the sequential merge (#1743).
            // #2183: a document is parsed only if one of its sites has no owner that is test code
            // already, and an attribute could mark it.
            let mut unmarked: BTreeMap<&DocumentKey, bool> = BTreeMap::new();
            for row in &rows {
                check()?;
                let owner = declarations[&row.fact.document].owner(&row.fact)?;
                *unmarked.entry(&row.fact.document).or_default() |=
                    owner.is_none_or(|owner| owner.role != DeclarationRole::Test);
            }
            let mut order = Vec::new();
            for (key, unmarked) in unmarked {
                check()?;
                let (shared, doc) = (native[key], native[key].input.borrow());
                let tree = unmarked
                    && doc.key.language == "rust"
                    && shared.tree.get().is_none()
                    && rust::may_be_marked(&doc.file.text);
                let keys = !keys_later && shared.keys.get().is_none();
                if tree || keys {
                    order.push((key, tree, keys));
                }
            }
            #[cfg(test)]
            for (_, tree, keys) in &order {
                count_display_parses(usize::from(*tree), usize::from(*keys));
            }
            {
                let request = parallel_check::RequestCheck::new(check);
                let workers = crate::parallel::default_workers();
                let result = map_all(&order, workers, &request, |&(key, tree, keys)| {
                    let check = &mut request.worker();
                    let (shared, doc) = (native[key], native[key].input.borrow());
                    if tree {
                        let tree = syntax(doc, false, check)?.0;
                        shared.tree.get_or_init(|| tree);
                    }
                    if keys {
                        let keys = callers::lookup_keys(doc, check)?;
                        shared.keys.get_or_init(|| keys);
                    }
                    Ok(())
                });
                request.result(result)?;
            }
            let mut sources = BTreeMap::new();
            for row in rows.iter() {
                owner_step(&mut work, check)?;
                let source = index(&row.fact.document)?;
                let target = index(&row.fact.target_document)?;
                let shared = native[&row.fact.document];
                let doc = shared.input.borrow();
                let ordinal = match sources.entry(source) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        let base = self.sources[source]
                            .as_deref()
                            .context("store_unavailable: reference display source absent")?;
                        // #1688: after every recorded site, not only those with a native
                        // target, so no display site shares an external or unresolved
                        // site's ordinal.
                        let ordinal = completeness::next_ordinal(base);
                        display.insert(source, base.clone());
                        entry.insert(ordinal)
                    }
                };
                let site = producer_site(
                    doc,
                    &declarations[&doc.key],
                    shared.tree.get(),
                    shared.keys.get(),
                    &declarations[&row.fact.target_document],
                    row,
                    *ordinal,
                    &mut work,
                    check,
                )?;
                *ordinal += 1;
                let found = display.get_mut(&source).expect("display source");
                record_site(
                    found,
                    site,
                    SiteResolution {
                        targets: BTreeSet::from([Target::Native(target)]),
                        ..Default::default()
                    },
                    false,
                    self.sample_limit,
                    &mut work,
                    check,
                )?;
            }
        }
        self.select_direction(
            selection.sources(),
            selection.sample_limit,
            SiteRules::default(),
            selection.destinations,
            selection.checkout_partial_files,
            &display,
            check,
        )
    }

    /// The references of the sources `paths` selects, with at most `sample_limit` sites per
    /// edge: what `project` returns for the same arguments.
    pub fn select(
        &self,
        paths: &[String],
        sample_limit: usize,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Projection> {
        self.select_under(paths, None, sample_limit, check)
    }

    /// [`Self::select`] of only the sources under the directory `prefix` (#837): what
    /// [`project_under`] returns for the same arguments.
    pub fn select_under(
        &self,
        paths: &[String],
        prefix: Option<&str>,
        sample_limit: usize,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Projection> {
        self.select_where(paths, prefix, None, &[], sample_limit, check)
    }

    /// [`Self::select_under`] of only the sources whose path is in `files`, when it is given:
    /// what [`project_where`] returns for the same arguments (#851).
    pub fn select_where(
        &self,
        paths: &[String],
        prefix: Option<&str>,
        files: Option<&BTreeSet<String>>,
        test_features: &[String],
        sample_limit: usize,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Projection> {
        self.select_classified(
            paths,
            prefix,
            files,
            test_features,
            sample_limit,
            SiteRules::default(),
            check,
        )
    }

    /// [`Self::select_where`], with each edge's sites judged as `rules` asks: calls
    /// classified (#1266, [`Projection::calls`]) and paths matched (#1270,
    /// [`Projection::paths`]).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn select_classified(
        &self,
        paths: &[String],
        prefix: Option<&str>,
        files: Option<&BTreeSet<String>>,
        test_features: &[String],
        sample_limit: usize,
        rules: SiteRules<'_>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Projection> {
        self.select_inner(
            Sources {
                paths,
                prefix,
                files,
                test_features,
            },
            sample_limit,
            rules,
            check,
        )
    }

    fn select_inner(
        &self,
        sources: Sources<'_>,
        sample_limit: usize,
        rules: SiteRules<'_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Projection> {
        self.select_direction(
            sources,
            sample_limit,
            rules,
            None,
            false,
            &BTreeMap::new(),
            check,
        )
    }

    pub(crate) fn select_files(
        &self,
        sources: &BTreeSet<String>,
        test_features: &[String],
        sample_limit: usize,
        rules: SiteRules<'_>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Projection> {
        self.select_direction(
            Sources {
                paths: &[],
                prefix: None,
                files: Some(sources),
                test_features,
            },
            sample_limit,
            rules,
            None,
            true,
            &BTreeMap::new(),
            check,
        )
    }

    pub(crate) fn select_incoming(
        &self,
        sources: &BTreeSet<String>,
        destinations: &BTreeSet<String>,
        test_features: &[String],
        sample_limit: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Projection> {
        self.select_direction(
            Sources {
                paths: &[],
                prefix: None,
                files: Some(sources),
                test_features,
            },
            sample_limit,
            SiteRules::default(),
            Some(destinations),
            true,
            &BTreeMap::new(),
            check,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn select_direction(
        &self,
        sources: Sources<'_>,
        sample_limit: usize,
        rules: SiteRules<'_>,
        destinations: Option<&BTreeSet<String>>,
        checkout_partial_files: bool,
        display: &BTreeMap<usize, SourceReferences>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Projection> {
        let classifier = rules.calls;
        ensure!(
            (1..=self.sample_limit).contains(&sample_limit),
            "invalid_request: reference sample limit"
        );
        let globs = path_globs(sources.paths, check)?;
        // #988: a gate of a named test feature makes its production sites test for this read.
        let gated = |gates: &[String]| {
            gates
                .iter()
                .any(|gate| sources.test_features.contains(gate))
        };
        let site_json = |site: &Site| {
            let mut value = json!(site);
            if gated(&site.gates) {
                value["role"] = json!("test");
            }
            value
        };
        let identities = &self.identities;
        let target_selected = |target: &Target| {
            destinations.is_none_or(|paths| match target {
                Target::Native(index) => paths.contains(&identities[*index].path),
                Target::External(_) => false,
            })
        };
        let mut emitted_modules = BTreeSet::new();
        let mut external_packages: BTreeMap<_, external::ExternalPackage> = BTreeMap::new();
        let mut coverage: BTreeMap<(String, bool), SiteCoverage> = BTreeMap::new();
        let mut production = Vec::new();
        let mut tests = Vec::new();
        let mut unresolved = Vec::new();
        let mut classified = classifier.map(|_| BTreeMap::new());
        let mut path_matches = BTreeMap::new();
        let mut owners = BTreeMap::new();
        let mut unresolved_owners = [OwnerCounts::default(), OwnerCounts::default()];
        let (mut scanned, mut mapped, mut semantic_sites) = (0usize, 0usize, 0usize);
        // #1688: an inbound relation into no destination is empty.
        let applicable = destinations.is_none_or(|members| !members.is_empty());
        let mut scope = completeness::Scope::default();
        for (source, native) in self.sources.iter().enumerate() {
            check()?;
            let path = &identities[source].path;
            if !sources.selects(&globs, path) {
                continue;
            }
            // #1688: every selected document is searched, read or not: a source capture
            // admitted without its text (#576) has no site rows, and is still a gap.
            if applicable {
                scope.document(&identities[source]);
            }
            let Some(found) = display.get(&source).or(native.as_deref()) else {
                continue;
            };
            let grouped = rules.group_path == Some(path.as_str());
            let selected_sites: BTreeMap<u32, (bool, bool)> = if destinations.is_some() {
                let mut sites = BTreeMap::new();
                for ((target, test, gates), edge) in &found.edges {
                    check()?;
                    if target_selected(target) {
                        for &(ordinal, semantic) in &edge.membership {
                            check()?;
                            sites.insert(ordinal, (*test || gated(gates), semantic));
                        }
                    }
                }
                sites
            } else {
                BTreeMap::new()
            };
            if applicable {
                scope.add(
                    found,
                    |ordinal| destinations.is_none() || selected_sites.contains_key(&ordinal),
                    check,
                )?;
            }
            if destinations.is_some() && selected_sites.is_empty() {
                continue;
            }
            scanned += 1;
            mapped += destinations.map_or(found.mapped, |_| selected_sites.len());
            semantic_sites += destinations.map_or(found.semantic, |_| {
                selected_sites
                    .values()
                    .filter(|(_, semantic)| *semantic)
                    .count()
            });
            emitted_modules.insert(source);
            emitted_modules.extend(found.proof.iter().copied());
            if destinations.is_some() {
                for &(test, semantic) in selected_sites.values() {
                    check()?;
                    let total = coverage.entry((path.clone(), test)).or_default();
                    total.sites += 1;
                    total.mapped += 1;
                    total.semantic += usize::from(semantic);
                }
            } else {
                for ((test, gates), row) in &found.coverage {
                    let total = coverage
                        .entry((path.clone(), *test || gated(gates)))
                        .or_default();
                    total.sites += row.sites;
                    total.mapped += row.mapped;
                    total.unresolved += row.unresolved;
                    total.semantic += row.semantic;
                }
            }
            if grouped {
                for ((test, gates), counts) in &found.unresolved_owners {
                    unresolved_owners[usize::from(*test || gated(gates))].merge(counts);
                }
            }
            // Incoming package descriptors belong to the legacy source membership, not
            // to sources admitted only by a display-side internal relationship.
            let mut legacy_member = destinations.is_none() || !display.contains_key(&source);
            if !legacy_member && let Some(native) = native {
                for ((target, _, _), edge) in &native.edges {
                    check()?;
                    if target_selected(target) && !edge.membership.is_empty() {
                        legacy_member = true;
                        break;
                    }
                }
            }
            let packages = legacy_member.then_some(&found.packages);
            for (identity, package) in packages
                .into_iter()
                .flat_map(|packages| self.external_packages.selected(source, packages))
            {
                match external_packages.get_mut(identity) {
                    Some(existing) if existing.evidence != package.evidence => {
                        existing.evidence.extend(package.evidence.iter().cloned());
                        existing.evidence.sort();
                        existing.evidence.dedup();
                    }
                    Some(_) => {}
                    None => {
                        external_packages.insert(identity.clone(), package.clone());
                    }
                }
            }
            // Edges that differ only in gates are one edge of the role this read gives them.
            let mut merged: BTreeMap<(&Target, bool), Vec<&EdgeSites>> = BTreeMap::new();
            for ((target, test, gates), edge) in &found.edges {
                check()?;
                if !target_selected(target) {
                    continue;
                }
                merged
                    .entry((target, *test || gated(gates)))
                    .or_default()
                    .push(edge);
            }
            for ((target, test), parts) in &merged {
                let mut kinds = KindCounts::default();
                let (mut count, mut semantic) = (0usize, 0usize);
                for part in parts {
                    count += part.count;
                    semantic += part.semantic;
                    kinds.merge(&part.kinds);
                }
                let (count, semantic) = (&count, &semantic);
                let in_order = |pick: fn(&EdgeSites) -> &Vec<Site>| {
                    let mut sites: Vec<&Site> = parts.iter().flat_map(|part| pick(part)).collect();
                    sites.sort_by_key(|site| site.ordinal);
                    sites
                };
                check()?;
                let target_key: &Target = target;
                let target = match target {
                    Target::Native(target) => {
                        emitted_modules.insert(*target);
                        json!(identities[*target])
                    }
                    Target::External(identity) => json!(identity),
                };
                let sampled: Vec<_> = in_order(|part| &part.calls)
                    .into_iter()
                    .chain(in_order(|part| &part.others))
                    .take(sample_limit)
                    .map(site_json)
                    .collect();
                let omitted = count - sampled.len();
                let tier = match semantic {
                    0 => "syntax",
                    n if n == count => "semantic",
                    _ => "mixed",
                };
                let mut edge = json!({"source":identities[source],"target":target,"count":count,
                    "kindCounts":kinds,"sites":sampled,"omittedSites":omitted,"evidenceTier":tier,"semanticSites":semantic});
                // The edge itself is detachable even when sampling omits other sites.
                if *semantic > 0
                    && let Some(projection) = &found.projection
                {
                    edge["projection"] = json!(projection);
                }
                let rows = if *test { &mut tests } else { &mut production };
                if grouped {
                    let mut counts = OwnerCounts::default();
                    for part in parts {
                        counts.merge(&part.owners);
                    }
                    owners.insert((*test, rows.len()), counts);
                }
                if let (Some(classifier), Some(classified)) = (classifier, classified.as_mut())
                    && parts.iter().any(|part| !part.call_facts.is_empty())
                {
                    let identity = &identities[source];
                    let mut calls = EdgeCalls::default();
                    let mut judged = BTreeSet::new();
                    for part in parts {
                        for fact in &part.call_facts {
                            check()?;
                            match classifier.classify((&identity.language, &identity.path), fact) {
                                CallClass::Judged => {
                                    calls.judged += 1;
                                    judged.insert(fact.ordinal as usize);
                                    if grouped {
                                        calls.owners.record(fact.attribution, RelationKind::Call);
                                    }
                                }
                                CallClass::Inherited => calls.inherited += 1,
                                CallClass::Unproven => calls.unproven += 1,
                            }
                        }
                    }
                    // Judged first, from the sampled calls and the witnesses of each key.
                    let mut candidates: Vec<&Site> = in_order(|part| &part.calls);
                    candidates.extend(in_order(|part| &part.witnesses));
                    candidates.sort_by_key(|site| site.ordinal);
                    calls.sites = candidates
                        .into_iter()
                        .filter(|site| judged.contains(&site.ordinal))
                        .take(sample_limit)
                        .map(site_json)
                        .collect();
                    classified.insert((*test, rows.len()), calls);
                }
                // #1270: the sites under each path selection of this package, before sampling.
                if let Target::External(identity) = target_key {
                    for (index, selection) in rules.paths.iter().enumerate() {
                        if !selection.selects(identity) {
                            continue;
                        }
                        check()?;
                        if let Some(paths) =
                            edge_paths(parts, selection, sample_limit, grouped, &site_json)
                        {
                            path_matches.insert((*test, rows.len(), index), paths);
                        }
                    }
                }
                rows.push(edge);
            }
            for (site, reason) in &found.unresolved {
                if destinations.is_some() {
                    continue;
                }
                check()?;
                unresolved.push(
                    json!({"source":identities[source],"site":site_json(site),"reason":reason}),
                );
            }
        }
        let emitted_modules: Vec<_> = emitted_modules
            .into_iter()
            .map(|i| &self.modules[i])
            .collect();
        let mut limitations = vec![
            STRUCTURAL_LIMITATION,
            RUST_LIMITATION,
            JAVASCRIPT_LIMITATION,
            PYTHON_LIMITATION,
            JAVA_LIMITATION,
        ];
        // #837: a prefix scopes the partly read files too, as it does every source. Without
        // one they stay checkout-wide.
        let partial_files: Vec<_> = self
            .partial_files
            .iter()
            .filter(|file| checkout_partial_files || sources.under(&file.path))
            .collect();
        let bounds_limitation = syntax_bounds::limitation(partial_files.len());
        if !partial_files.is_empty() {
            limitations.push(&bounds_limitation);
        }
        if self.producers.is_empty() {
            limitations.push(SYNTAX_ONLY_LIMITATION);
        } else {
            limitations.push(SEMANTIC_LIMITATION);
        }
        let semantic_producers: Vec<_> = self
            .producers
            .iter()
            .map(|(language, producer)| json!({"language":language,"producerId":producer}))
            .collect();
        check()?;
        Ok(Projection {
            owners,
            unresolved_owners,
            data: json!({
                "referencesVersion":"references:v2","indexGeneration":self.pin.index_generation.to_string(),
                "indexRevision":self.pin.index_revision,"evidenceTier":if semantic_sites > 0 { "mixed" } else { "syntax" },"semanticComplete":false,
                "semanticProducers":semantic_producers,
                "semanticDocumentStatus":{"olderBasis":self.document_status[0],
                    "catchingUp":self.document_status[1],"needsReimport":self.document_status[2]},
                "partial":self.document_status.iter().any(|&count| count > 0),
                "modules":emitted_modules,"externalPackages":external_packages.into_values().collect::<Vec<_>>(),"production":production,"tests":tests,"unresolved":unresolved,
                "counts":{"scannedDocuments":scanned,"mappedSites":mapped,"unresolvedSites":unresolved.len(),"semanticSites":semantic_sites},
                "partialFiles":partial_files,
                "limitations":limitations
            }),
            modules: self.modules.clone(),
            coverage,
            calls: classified,
            rust_crates: self.rust_crates.clone(),
            paths: path_matches,
            path_selections: rules.paths.to_vec(),
            scope,
        })
    }
}

pub(crate) const RECOVERED_DISPLAY_SITE: &str = "_recoveredDisplaySite";

thread_local! {
    static MARK_RECOVERED_DISPLAY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Explore's synchronous display read needs to distinguish recovered sites before
/// compacting them. Standalone display and shared rule reads never request the marker.
pub(crate) fn mark_recovered_display_sites<T>(read: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            MARK_RECOVERED_DISPLAY.set(self.0);
        }
    }
    let _restore = Restore(MARK_RECOVERED_DISPLAY.replace(true));
    read()
}

#[allow(clippy::too_many_arguments)]
fn producer_site(
    doc: &DocumentInput,
    source: &TargetDocument<'_>,
    tree: Option<&Tree>,
    keys: Option<&BTreeMap<String, String>>,
    target: &TargetDocument<'_>,
    row: &McpProducerReference,
    ordinal: usize,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Site> {
    let fact = &row.fact;
    let decl = target
        .by_sid
        .get(fact.target_syntax_id.as_str())
        .context("store_unavailable: reference display target absent")?;
    let owner = source.owner(fact)?;
    let (start, end) = (fact.range.start, fact.range.end);
    let spelling = doc
        .file
        .text
        .get(start..end)
        .context("store_unavailable: reference display span")?;
    let mut role = owner.map(|d| match d.role {
        DeclarationRole::Test => "test",
        DeclarationRole::Production => "production",
    });
    let mut gates = Vec::new();
    if role != Some("test")
        && let Some(tree) = tree
    {
        let marks = rust::site_marks(doc, tree, start, end, work, check)?;
        if marks.test {
            role = Some("test");
        } else {
            gates = marks.features;
        }
    }
    let mut fields = BTreeMap::new();
    let freshness = serde_json::to_value(row.provenance.freshness)?;
    crate::architecture_inputs::set_freshness_fields(
        &mut fields,
        freshness.as_str().expect("freshness enum"),
        row.projection.as_ref(),
    )?;
    let mut metadata = SemanticMetadata::default();
    for (key, value) in fields {
        metadata.insert(key, value);
    }
    metadata.insert(
        "historicalContentHash".into(),
        json!(row.provenance.content_hash),
    );
    metadata.insert("basis".into(), json!(row.provenance.basis));
    metadata.insert("derivedFrom".into(), json!(row.provenance.derived_from));
    metadata.insert("evidenceKind".into(), json!(row.provenance.evidence_kind));
    if MARK_RECOVERED_DISPLAY.get() {
        metadata.insert(
            RECOVERED_DISPLAY_SITE.into(),
            json!({
                "producerId":row.provenance.producer_id,
                "document":row.provenance.document,
                "revisionId":row.provenance.revision_id,
            }),
        );
    }
    if let Some(origin) = row.origin {
        metadata.insert("origin".into(), json!(origin));
    }
    Ok(Site {
        owner_syntax_id: owner.map(|d| d.syntax_id.clone()),
        role,
        range: fact.range.clone(),
        lines: Some(lines_of(&source.newlines, start, end)),
        relation_kind: if fact.roles.contains(&crate::semantic_records::Role::Type) {
            RelationKind::Type
        } else {
            RelationKind::Reference
        },
        spelling: spelling.to_owned(),
        call_id: None,
        caller: None,
        caller_reason: Some("syntax_only"),
        owner: owner.map(|d| SiteOwner {
            syntax_id: d.syntax_id.clone(),
            name: (d.kind != "module").then(|| d.name.clone()).flatten(),
            stable_lookup_key: keys.and_then(|keys| keys.get(&d.syntax_id)).cloned(),
        }),
        target: Some(ReferenceTarget {
            syntax_id: decl.syntax_id.clone(),
            display_key: display_key(decl),
            document: (*decl.document).clone(),
            lines: lines_of(&target.newlines, decl.range.start, decl.range.end),
        }),
        target_reason: None,
        mapping: "semantic",
        provenance_id: Some(row.provenance.id.clone()),
        semantic_metadata: metadata,
        gates,
        ordinal,
        owner_index: None,
        anonymous: false,
        target_declaration: None,
        item: None,
        // Display-only: a grouped explanation (#1703) never reads producer sites.
        attribution: Attribution::default(),
    })
}

const STRUCTURAL_LIMITATION: &str = "Structural file conventions are not compiler, package, type or call resolution; missing sites do not prove absence.";
const RUST_LIMITATION: &str = "Rust expands captured public names through proved lexical modules and bounded import/reexport chains; cfg, macros, unproved ownership and unknown in-repo names remain uncertain. Declared external roots identify packages only.";
const JAVASCRIPT_LIMITATION: &str = "JavaScript expands captured named ESM exports through bounded relative forwarding; stars exclude default. Ambiguous names, dynamic namespaces and unproved bindings remain uncertain. Static sources retain module evidence; declared npm roots and the partial pinned Node catalog identify packages only.";
const PYTHON_LIMITATION: &str = "Python expands proved checkout-root and declared pyproject source-root modules and package exports with bounded import forwarding and literal-list __all__; dynamic namespaces, ambiguous bindings and unproved package layouts remain uncertain. The pinned CPython 3.12 stdlib catalog labels roots only; third-party distribution mappings remain unknown.";
const JAVA_LIMITATION: &str = "Java expands captured public top-level types from declared packages, with explicit and lexical shadowing; static/member types and unproved third-party prefixes remain unresolved. Java labels identify package families only; javax requires an exact package in the pinned OpenJDK 25 catalog, not proof of members or installed-JDK availability.";
const SYNTAX_ONLY_LIMITATION: &str = "No selected semantic producer has fresh bindings for these documents; every site is structural syntax evidence.";
const SEMANTIC_LIMITATION: &str = "Semantic sites use selected producer bindings. Historical basis-P sites retain their original claims and proof basis, never fresh or current absence. Pending endpoints stop semantic traversal; independent structural sites describe captured native-N syntax only.";

/// The short code a compact answer gives a references limitation in place of its text
/// (#1672), or `None` for a text this module does not write.
pub(crate) fn limitation_code(text: &str) -> Option<&'static str> {
    Some(match text {
        STRUCTURAL_LIMITATION => "structuralConventions",
        RUST_LIMITATION => "rustNames",
        JAVASCRIPT_LIMITATION => "javascriptNames",
        PYTHON_LIMITATION => "pythonNames",
        JAVA_LIMITATION => "javaNames",
        SYNTAX_ONLY_LIMITATION => "syntaxOnly",
        SEMANTIC_LIMITATION => "semanticBindings",
        _ if syntax_bounds::is_limitation(text) => "partialFiles",
        _ => return None,
    })
}

/// The sites of one merged edge to a Rust package under `selection` (#1270): exact counts from
/// the edge's path tallies, and samples drawn from its kept sites in the edge's own order,
/// calls first. `None` when no site matches or is unknown.
fn edge_paths(
    parts: &[&EdgeSites],
    selection: &PathSelection,
    sample_limit: usize,
    grouped: bool,
    site_json: &impl Fn(&Site) -> Value,
) -> Option<EdgePaths> {
    let mut matched = (0usize, KindCounts::default());
    let mut unknown = (0usize, KindCounts::default());
    let mut matched_owners = OwnerCounts::default();
    let mut unknown_owners = OwnerCounts::default();
    let mut classes: BTreeMap<&ItemPath, PathMatch> = BTreeMap::new();
    for part in parts {
        for (path, tally) in &part.paths {
            let class = *classes
                .entry(path.as_ref())
                .or_insert_with(|| selection.classify(path));
            let (into, owners) = match class {
                PathMatch::Match => (&mut matched, &mut matched_owners),
                PathMatch::Unknown => (&mut unknown, &mut unknown_owners),
                PathMatch::None => continue,
            };
            into.0 += tally.count;
            into.1.merge(&tally.kinds);
            if grouped {
                owners.merge(&tally.owners);
            }
        }
    }
    if matched.0 == 0 && unknown.0 == 0 {
        return None;
    }
    // Every kept site, in sample order: calls, then the rest, each by site order.
    let mut kept: Vec<&Site> = parts
        .iter()
        .flat_map(|part| part.calls.iter().chain(&part.others).chain(&part.witnesses))
        .collect();
    kept.sort_by_key(|site| (site.relation_kind != RelationKind::Call, site.ordinal));
    let sample = |wanted: PathMatch| -> Vec<Value> {
        kept.iter()
            .filter(|site| {
                site.item
                    .as_deref()
                    .and_then(|path| classes.get(path))
                    .is_some_and(|class| *class == wanted)
            })
            .take(sample_limit)
            .map(|site| site_json(site))
            .collect()
    };
    let matched_sites = if matched.0 > 0 {
        sample(PathMatch::Match)
    } else {
        Vec::new()
    };
    let unknown_sites = if unknown.0 > 0 {
        sample(PathMatch::Unknown)
    } else {
        Vec::new()
    };
    Some(EdgePaths {
        matched: matched.0,
        matched_kinds: json!(matched.1),
        matched_sites,
        unknown: unknown.0,
        unknown_kinds: json!(unknown.1),
        unknown_sites,
        owners: if matched.0 > 0 {
            matched_owners
        } else {
            unknown_owners
        },
        reasons: if unknown.0 > 0 {
            BTreeSet::from([item_path::THROUGH_GLOB])
        } else {
            BTreeSet::new()
        },
    })
}

/// A semantic target's document: its line starts and declarations by syntax ID, filled on
/// first use.
struct TargetDocument<'a> {
    newlines: Vec<usize>,
    by_sid: BTreeMap<&'a str, &'a Declaration>,
    /// What is around each unnamed `function` expression (#1886).
    unnamed: BTreeMap<&'a str, &'a Declaration>,
}
impl<'a> TargetDocument<'a> {
    fn new(doc: &'a DocumentInput) -> Self {
        Self {
            newlines: newlines(&doc.file.text),
            by_sid: doc
                .declarations
                .iter()
                .map(|d| (d.syntax_id.as_str(), d))
                .collect(),
            unnamed: crate::closures::around_unnamed_functions(&doc.declarations, |_| true),
        }
    }

    /// The declaration a producer's reference in this document is in.
    fn owner(
        &self,
        fact: &crate::semantic_records::ProducerReference,
    ) -> Result<Option<&'a Declaration>> {
        let Some(id) = fact.owner_syntax_id.as_deref() else {
            return Ok(None);
        };
        let owner = self.unnamed.get(id).or_else(|| self.by_sid.get(id));
        owner
            .copied()
            .map(Some)
            .context("store_unavailable: reference display owner absent")
    }
}

fn newlines(text: &str) -> Vec<usize> {
    text.bytes()
        .enumerate()
        .filter_map(|(i, b)| (b == b'\n').then_some(i))
        .collect()
}

/// The 1-based inclusive lines of a byte range, given the document's newline offsets.
fn lines_of(newlines: &[usize], start: usize, end: usize) -> Lines {
    Lines {
        start: newlines.partition_point(|&p| p < start) + 1,
        end: newlines.partition_point(|&p| p < end.saturating_sub(1)) + 1,
    }
}

/// Why a site has no `target`, by first match. `outcome` is the site's binding outcome.
fn target_reason(
    structural: bool,
    has_producer: bool,
    outcome: Option<&SemanticOutcome>,
) -> &'static str {
    match outcome {
        _ if structural && !has_producer => "structural_only",
        Some(SemanticOutcome::External(_)) => "external",
        Some(SemanticOutcome::Ambiguous) => "ambiguous",
        _ => "unresolved",
    }
}

/// The written path of a declaration: its document and dotted ancestors.
pub(crate) fn display_key(d: &Declaration) -> String {
    let mut segments: Vec<String> = d
        .ancestors
        .iter()
        .map(|key| {
            key.name
                .clone()
                .unwrap_or_else(|| format!("{}@{}", key.kind, key.ordinal))
        })
        .collect();
    segments.push(
        d.name
            .clone()
            .unwrap_or_else(|| format!("{}@{}", d.kind, d.range.start)),
    );
    format!("{}#{}", d.document.path, segments.join("."))
}

/// How a semantic binding resolves a site, or `None` to keep its structural result
/// (`structural` is `None` for a semantic-only site, which is then dropped).
#[cfg(test)]
fn semantic_resolution(
    anchor: &SemanticAnchor,
    structural: Option<&SiteResolution>,
    locate: &impl Fn(usize, &str) -> Option<usize>,
) -> Option<SiteResolution> {
    shared::semantic_charge_resolution(
        &shared::SemanticCharge::new(anchor).ok()?,
        structural,
        locate,
    )
}

enum CatalogJob {
    Rust(
        Box<(
            (rust::Catalog, rust::RustExecution),
            external::RustPackages,
            Option<rust::kept::Prepared>,
        )>,
    ),
    /// A kept Rust catalog that cannot take this change (#1315).
    Declined,
    Java(Box<java::Catalog>),
    Python(Box<python::Catalog>),
    Javascript(Box<Option<javascript::Catalog>>),
}

struct PreparedFile {
    source: usize,
    work: Work,
    sites: Vec<PreparedSite>,
}

/// One site of a document: a structural syntax site (`raw`), possibly bound by a
/// semantic anchor, or a semantic-only call or type site (#523).
struct PreparedSite {
    raw: Option<RawSite>,
    site: Site,
    anchor: Option<usize>,
}

/// The declaration, enclosing call and lines of one site range.
struct SiteContext<'a> {
    doc: &'a DocumentInput,
    declarations: RangeIndex<'a>,
    calls: RangeIndex<'a>,
    newlines: Vec<usize>,
    callers: callers::Callers<'a>,
    keys: BTreeMap<String, String>,
    tree: &'a Tree,
}
impl SiteContext<'_> {
    #[allow(clippy::too_many_arguments)]
    fn site(
        &self,
        start: usize,
        end: usize,
        kind: &'static str,
        spelling: String,
        call_id: Option<String>,
        published: Option<(usize, usize)>,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Site> {
        let doc = self.doc;
        let before = work.used;
        let candidates = self.declarations.enclosing(start, end, work, check)?;
        let (published_start, published_end) = published.unwrap_or((start, end));
        let published_range = crate::native_evidence::Range {
            start: published_start,
            end: published_end,
        };
        // A `#[path]` import is grouped under the `mod` item that gives it its owner and
        // role (#1703), though its published range is the attribute's.
        let attribution = Attribution::of(doc, &candidates, work.used - before)?;
        let owner_index = owner(doc, candidates);
        let owner = owner_index.map(|index| &doc.declarations[index]);
        let site_owner = owner.map(|d| {
            let file_module = d.kind == "module" && d.ancestors.is_empty();
            SiteOwner {
                syntax_id: d.syntax_id.clone(),
                name: if d.kind == "module" {
                    None
                } else {
                    d.name.clone()
                },
                stable_lookup_key: if file_module {
                    None
                } else {
                    self.keys.get(&d.syntax_id).cloned()
                },
            }
        });
        let mut role = owner.map(|d| match d.role {
            DeclarationRole::Test => "test",
            DeclarationRole::Production => "production",
        });
        // A `#[cfg(test)]` statement, block, arm or `use` item is no declaration, so no
        // stored role covers it (#988). A feature gate is kept for the read to judge.
        let mut gates = Vec::new();
        if role == Some("production") && doc.key.language == "rust" {
            let marks = rust::site_marks(doc, self.tree, start, end, work, check)?;
            if marks.test {
                role = Some("test");
            } else {
                gates = marks.features;
            }
        }
        let range = crate::native_evidence::Range { start, end };
        let call_id = match call_id {
            Some(id) => Some(id),
            None => {
                let candidates = self.calls.enclosing(start, end, work, check)?;
                let mut exact = None;
                for &index in &candidates {
                    owner_step(work, check)?;
                    if callers::matches_site(&doc.calls[index], &range)
                        && exact.is_none_or(|previous| index < previous)
                    {
                        exact = Some(index);
                    }
                }
                exact
                    .or_else(|| candidates.into_iter().min())
                    .map(|index| doc.calls[index].id.clone())
            }
        };
        let (mut caller, mut caller_reason) = self.callers.get(call_id.as_deref(), &range);
        // R1: an import stays an import and a structural callee path is a call.
        let relation_kind = match RelationKind::from_raw(kind) {
            RelationKind::Reference if self.callers.measured(call_id.as_deref(), &range) => {
                RelationKind::Call
            }
            RelationKind::Type => {
                // A caller belongs to a call or an import, never a type site.
                (caller, caller_reason) = (None, Some("syntax_only"));
                RelationKind::Type
            }
            kind => kind,
        };
        Ok(Site {
            owner: site_owner,
            target: None,
            target_reason: None,
            caller,
            caller_reason,
            owner_syntax_id: owner.map(|d| d.syntax_id.clone()),
            role,
            range: published_range,
            lines: (!doc.file.text.is_empty())
                .then(|| lines_of(&self.newlines, published_start, published_end)),
            relation_kind,
            spelling,
            call_id,
            mapping: "structural",
            provenance_id: None,
            semantic_metadata: SemanticMetadata::default(),
            gates,
            ordinal: 0,
            owner_index: owner_index.and_then(|index| u32::try_from(index).ok()),
            attribution,
            anonymous: doc.key.language == "java" && java_anonymous_body(self.tree, start, end),
            target_declaration: None,
            item: None,
        })
    }
}

/// Whether the nearest type body around the Java site at `start..end` is the body of an
/// anonymous class or of an enum constant (#1266): a type no declaration records, whose
/// supertypes a `within` access rule cannot know. The walk is bounded by the tree's depth.
fn java_anonymous_body(tree: &Tree, start: usize, end: usize) -> bool {
    let mut node = tree.root_node().descendant_for_byte_range(start, end);
    while let Some(current) = node {
        if matches!(
            current.kind(),
            "class_body" | "interface_body" | "enum_body" | "annotation_type_body"
        ) {
            return current.kind() == "class_body"
                && current.parent().is_some_and(|parent| {
                    matches!(
                        parent.kind(),
                        "object_creation_expression" | "enum_constant"
                    )
                });
        }
        node = current.parent();
    }
    false
}

fn merge_work(work: &mut Work, used: usize, check: &mut impl FnMut() -> Result<()>) -> Result<()> {
    check()?;
    // The request total, not the phase whose count tipped it over (#894).
    ensure!(work.charge(used), "bounded_work: reference work total");
    Ok(())
}

fn prepare_file(
    source: usize,
    doc: &DocumentInput,
    tree: &Tree,
    limit: usize,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<PreparedFile> {
    let mut work = Work::new(limit);
    let raw = extract(doc, tree, &mut work, check)?;
    let keys = if raw.is_empty() && doc.semantic.anchors.is_empty() {
        BTreeMap::new()
    } else {
        callers::lookup_keys(doc, check)?
    };
    let context = SiteContext {
        doc,
        callers: callers::Callers::with_keys(doc, &keys),
        keys,
        declarations: RangeIndex::new(doc.declarations.iter().map(|d| &d.range), &mut work, check)?,
        calls: RangeIndex::new(doc.calls.iter().map(|c| &c.range), &mut work, check)?,
        newlines: newlines(&doc.file.text),
        tree,
    };
    // Semantic anchors by start offset (#523). A structural site consumes every anchor
    // inside it, and a call joined on its whole invocation that starts with it; it is
    // bound by the anchor that ends where it ends (its final name or callee, a call
    // first), else by such an invocation.
    let anchors = &doc.semantic.anchors;
    let usable = |anchor: &SemanticAnchor| {
        anchor.range.start < anchor.range.end
            && doc
                .file
                .text
                .get(anchor.range.start..anchor.range.end)
                .is_some()
    };
    let mut anchors_by_start: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, anchor) in anchors.iter().enumerate() {
        owner_step(&mut work, check)?;
        if usable(anchor) {
            anchors_by_start
                .entry(anchor.range.start)
                .or_default()
                .push(index);
        }
    }
    let mut consumed = vec![false; anchors.len()];
    let mut seen = BTreeSet::new();
    let mut sites = Vec::new();
    for item in raw {
        check()?;
        if !seen.insert((item.start, item.end, item.kind, item.spelling.clone())) {
            continue;
        }
        // #1271: a `#[path]` site takes the role of the `mod` item its attribute is on.
        let (start, end) = item.attributed.unwrap_or((item.start, item.end));
        let site = context.site(
            start,
            end,
            item.kind,
            item.spelling.clone(),
            None,
            item.attributed.map(|_| (item.start, item.end)),
            &mut work,
            check,
        )?;
        // A path reach is structural: no semantic anchor binds it, and it consumes none.
        if rust::reach::is_reach(item.kind) {
            sites.push(PreparedSite {
                raw: Some(item),
                site,
                anchor: None,
            });
            continue;
        }
        let mut anchor: Option<usize> = None;
        let mut invocation: Option<usize> = None;
        let mut historical_anchor: Option<usize> = None;
        let bound_end = unnamed_import_path_end(doc, tree, &item).unwrap_or(item.end);
        for (_, indexes) in anchors_by_start.range(item.start..item.end) {
            for &index in indexes {
                owner_step(&mut work, check)?;
                let candidate = &anchors[index];
                if candidate.range.end <= item.end {
                    consumed[index] = true;
                    if candidate.metadata.contains_key("projection") {
                        historical_anchor = historical_anchor.or(Some(index));
                    }
                } else if candidate.call_id.is_some() && candidate.range.start == item.start {
                    consumed[index] = true;
                    invocation = invocation.or(Some(index));
                    continue;
                } else {
                    continue;
                }
                if candidate.range.end == bound_end
                    && anchor.is_none_or(|best| {
                        let best = &anchors[best];
                        (candidate.call_id.is_some(), candidate.range.start)
                            > (best.call_id.is_some(), best.range.start)
                    })
                {
                    anchor = Some(index);
                }
            }
        }
        sites.push(PreparedSite {
            raw: Some(item),
            site,
            anchor: anchor.or(invocation).or(historical_anchor),
        });
    }
    // Calls and type references with an internal target that no structural site covers
    // are sites of their own, one per range (a call first). Unbound, ambiguous,
    // unresolved and external bindings add no site. An older-basis projection (#620)
    // follows the same rule, so it answers P's sites with labels and never a superset
    // of them (#934): a binding that was such a site at P, and whose endpoint is now
    // catching up, is a boundary site; any other boundary is never a site of its own.
    let mut covered = BTreeSet::new();
    for calls_first in [true, false] {
        for (index, anchor) in anchors.iter().enumerate() {
            check()?;
            if anchor.call_id.is_some() != calls_first
                || consumed[index]
                || !usable(anchor)
                || !match anchor.outcome {
                    SemanticOutcome::Internal(..) => true,
                    SemanticOutcome::Boundary => anchor.basis_site,
                    _ => false,
                }
                || (anchor.call_id.is_none() && !anchor.type_role)
                || !covered.insert((anchor.range.start, anchor.range.end))
            {
                continue;
            }
            let site = context.site(
                anchor.range.start,
                anchor.range.end,
                if calls_first { "call" } else { "type" },
                doc.file.text[anchor.range.start..anchor.range.end].to_owned(),
                anchor.call_id.clone(),
                None,
                &mut work,
                check,
            )?;
            sites.push(PreparedSite {
                raw: None,
                site,
                anchor: Some(index),
            });
        }
    }
    Ok(PreparedFile {
        source,
        work,
        sites,
    })
}

/// Where the path of a Rust import site that names no item of its own ends (#1493, #1741).
/// A `path as _` import binds no name, and a `path::*` glob none of its path's, at the top of
/// a `use` or as a leaf of a use-tree group alike; no producer names the `_` or the `*`. The
/// site is bound by the anchor where its path ends: the item `as _` brings into scope, or the
/// module the glob reads. `None` for any other site, a glob with no path of its own included.
fn unnamed_import_path_end(doc: &DocumentInput, tree: &Tree, site: &RawSite) -> Option<usize> {
    if site.kind != "import" || doc.key.language != "rust" {
        return None;
    }
    let node = tree
        .root_node()
        .descendant_for_byte_range(site.start, site.end)?;
    if node.byte_range() != (site.start..site.end) {
        return None;
    }
    match node.kind() {
        "use_as_clause" => {
            let alias = node.child_by_field_name("alias")?;
            if doc.file.text.get(alias.byte_range()) != Some("_") {
                return None;
            }
            node.child_by_field_name("path").map(|path| path.end_byte())
        }
        "use_wildcard" => {
            let mut cursor = node.walk();
            let path = node
                .named_children(&mut cursor)
                .find(|child| !child.is_extra())?;
            Some(path.end_byte())
        }
        _ => None,
    }
}

fn map_batch<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    request: &parallel_check::RequestCheck<'_>,
    prepare: impl Fn(&T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    request.check()?;
    let results =
        crate::parallel::map_ordered(items, workers, &request.stopped, |_, item| prepare(item));
    results
        .into_iter()
        .map(|slot| slot.context("reference request stopped")?)
        .collect()
}

/// Map every item in one parallel pass. After a failure no later item starts;
/// every earlier item still runs, so the error returned is the first in input
/// order whatever the schedule.
fn map_all<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    request: &parallel_check::RequestCheck<'_>,
    f: impl Fn(&T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    map_all_hooked(items, workers, request, &|_| {}, &|_| {}, f)
}

/// `map_all` with test hooks: `entered` runs after an index is claimed and
/// before it may be skipped; `failed` runs after a failure is recorded.
fn map_all_hooked<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    request: &parallel_check::RequestCheck<'_>,
    entered: &(dyn Fn(usize) + Sync),
    failed: &(dyn Fn(usize) + Sync),
    f: impl Fn(&T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    request.check()?;
    use std::sync::atomic::{AtomicUsize, Ordering};
    // Lowest failed index so far. Only items after it are skipped, so a skipped
    // slot always follows an actual error in input order.
    let first_failure = AtomicUsize::new(usize::MAX);
    let results = crate::parallel::map_ordered(items, workers, &request.stopped, |index, item| {
        entered(index);
        if index > first_failure.load(Ordering::Acquire) {
            return None;
        }
        let result = f(item);
        if result.is_err() {
            first_failure.fetch_min(index, Ordering::AcqRel);
            failed(index);
        }
        Some(result)
    });
    results
        .into_iter()
        .map(|slot| slot.flatten().context("reference request stopped")?)
        .collect()
}

/// JavaScript and TypeScript share one import-resolution family.
fn script_family(language: &str) -> bool {
    matches!(language, "javascript" | "typescript")
}
fn grammar(key: &DocumentKey) -> Result<tree_sitter::Language> {
    Ok(match key.language.as_str() {
        "java" => tree_sitter_java::LANGUAGE.into(),
        "rust" => tree_sitter_rust::LANGUAGE.into(),
        "python" => tree_sitter_python::LANGUAGE.into(),
        "javascript" => tree_sitter_javascript::LANGUAGE.into(),
        "typescript" => crate::indexer_ts::grammar(&key.path),
        _ => anyhow::bail!("store_unavailable: reference language"),
    })
}
/// A document's syntax, and whether it is [`syntax_bounds::unread_tree`]: the tree of a Rust
/// source past measurement's parse-work budget, whether indexing found it so (`unparsed`, never
/// parsed again) or this bounded parse does (#1300).
fn syntax(
    doc: &DocumentInput,
    unparsed: bool,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<(Tree, bool)> {
    let grammar = grammar(&doc.key)?;
    let tree = if unparsed {
        None
    } else {
        syntax_bounds::parse_stored(
            &doc.key.language,
            &grammar,
            &doc.file.text,
            "bounded_work: reference parser stopped",
            check,
        )?
    };
    Ok(match tree {
        Some(tree) => (tree, false),
        None => (syntax_bounds::unread_tree(&doc.file.text), true),
    })
}
/// A document's [`syntax`], parsed.
#[cfg(test)]
fn parse(doc: &DocumentInput, check: &mut impl FnMut() -> Result<()>) -> Result<Tree> {
    Ok(syntax(doc, false, check)?.0)
}
/// Depth-first over named syntax. What lies past the bounds and inside a parser error is
/// skipped: the projection's scan of this tree reported it.
pub(crate) fn walk<'a, C: FnMut() -> Result<()>>(
    root: Node<'a>,
    check: &mut C,
    visit: &mut impl FnMut(Node<'a>, &mut C) -> Result<bool>,
) -> Result<()> {
    let mut stack = vec![(root, 0)];
    let mut visits = 0;
    while let Some((node, depth)) = stack.pop() {
        check()?;
        visits += 1;
        if visits > VISITS {
            break;
        }
        if depth > DEPTH || node.is_error() {
            continue;
        }
        if !visit(node, check)? {
            let mut cursor = node.walk();
            let children: Vec<_> = node.named_children(&mut cursor).collect();
            for child in children.into_iter().rev() {
                stack.push((child, depth + 1));
            }
        }
    }
    Ok(())
}
fn text<'a>(doc: &'a DocumentInput, node: Node<'_>) -> &'a str {
    &doc.file.text[node.byte_range()]
}
pub(crate) struct RangeIndex<'a> {
    ranges: Vec<(usize, &'a crate::native_evidence::Range)>,
    max_ends: Vec<usize>,
}
impl<'a> RangeIndex<'a> {
    pub(crate) fn new(
        ranges: impl Iterator<Item = &'a crate::native_evidence::Range>,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let mut indexed = Vec::new();
        for (index, range) in ranges.enumerate() {
            owner_step(work, check)?;
            indexed.push((index, range));
        }
        indexed.sort_by_key(|(index, range)| (range.start, *index));
        check()?;
        let mut result = Self {
            max_ends: vec![0; indexed.len()],
            ranges: indexed,
        };
        result.build(0, result.ranges.len(), work, check)?;
        Ok(result)
    }

    fn build(
        &mut self,
        left: usize,
        right: usize,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<usize> {
        if left == right {
            return Ok(0);
        }
        owner_step(work, check)?;
        let mid = left + (right - left) / 2;
        let end = self.ranges[mid]
            .1
            .end
            .max(self.build(left, mid, work, check)?)
            .max(self.build(mid + 1, right, work, check)?);
        self.max_ends[mid] = end;
        Ok(end)
    }

    pub(crate) fn enclosing(
        &self,
        start: usize,
        end: usize,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Vec<usize>> {
        let mut found = Vec::new();
        let mut pending = vec![(0, self.ranges.len())];
        while let Some((left, right)) = pending.pop() {
            if left == right {
                continue;
            }
            owner_step(work, check)?;
            let mid = left + (right - left) / 2;
            // A spanning file module must not prevent pruning unrelated subtrees.
            if self.ranges[left].1.start > start || self.max_ends[mid] < end {
                continue;
            }
            let (index, range) = self.ranges[mid];
            if range.start <= start && range.end >= end {
                found.push(index);
            }
            pending.push((mid + 1, right));
            pending.push((left, mid));
        }
        Ok(found)
    }
}

/// What app detection reads of the Cargo workspace model the resolver proves crate roots with
/// (#1569, slice 3), so that the two never disagree about `members`, `exclude` or a malformed
/// pattern.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NestedWorkspaceRoots {
    /// Each proved nested workspace root's manifest path, with the manifest paths of its proved
    /// members, its own included when it is a package. A root that some source set does not
    /// prove is left out.
    pub proved: BTreeMap<String, Vec<String>>,
    /// The retained nested manifests the model could not read as a workspace root: those that
    /// do not parse, or have a `workspace` key and are neither proved nor refused as
    /// overlapping another root. A refused root, and every manifest under one, is not here.
    pub unread: BTreeSet<String>,
}

/// The nested workspace roots of `manifests` (#1569, slice 3), from
/// [`cargo_workspace::Workspace`], bounded as it is.
pub(crate) fn nested_workspace_roots(
    manifests: &[external::ManifestInput],
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<NestedWorkspaceRoots> {
    let workspace = cargo_workspace::Workspace::new(manifests, work, check)?;
    let nested = workspace.nested_roots();
    let unproved: BTreeSet<&str> = nested
        .unproved
        .iter()
        .map(|(_, path)| path.as_str())
        .collect();
    let mut roots = NestedWorkspaceRoots::default();
    for (_, path, members) in &nested.proved {
        owner_step(work, check)?;
        if !unproved.contains(path.as_str()) {
            roots.proved.insert(path.clone(), members.clone());
        }
    }
    for (source_set, path) in &nested.unproved {
        owner_step(work, check)?;
        if !workspace.refused(source_set, path) {
            roots.unread.insert(path.clone());
        }
    }
    Ok(roots)
}

pub(crate) fn owner(doc: &DocumentInput, mut owners: Vec<usize>) -> Option<usize> {
    // An unnamed `function` names nothing: the site is in what is around it (#1886).
    owners.retain(|&index| !crate::closures::is_unnamed_function(&doc.declarations[index]));
    owners.sort_by_key(|&index| {
        let d = &doc.declarations[index];
        (
            d.range.end - d.range.start,
            d.kind == "module",
            std::cmp::Reverse(d.ancestors.len()),
            index,
        )
    });
    let index = *owners.first()?;
    let first = &doc.declarations[index];
    if owners.get(1).is_some_and(|&index| {
        let d = &doc.declarations[index];
        d.range == first.range && d.kind == first.kind && d.ancestors.len() == first.ancestors.len()
    }) {
        None
    } else {
        Some(index)
    }
}
fn opaque(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "macro_invocation"
            | "macro_definition"
            | "token_tree"
            | "attribute_item"
            | "inner_attribute_item"
    )
}
fn raw(
    doc: &DocumentInput,
    node: Node<'_>,
    kind: &'static str,
    destination: std::result::Result<Vec<String>, &'static str>,
) -> RawSite {
    RawSite {
        start: node.start_byte(),
        end: node.end_byte(),
        kind,
        spelling: text(doc, node).to_owned(),
        destination,
        namespace: None,
        attributed: None,
    }
}
fn extract(
    doc: &DocumentInput,
    tree: &Tree,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<RawSite>> {
    if doc.key.language == "rust" {
        return rust::extract(doc, tree, work, check);
    }
    if doc.key.language == "java" {
        return java::extract(doc, tree, work, check);
    }
    if doc.key.language == "python" {
        return python::extract(doc, tree, work, check);
    }
    if script_family(&doc.key.language) {
        return javascript::extract(doc, tree, work, check);
    }
    Ok(Vec::new())
}
fn find(
    doc: &DocumentInput,
    candidates: &[String],
    documents: &BTreeMap<DocumentKey, usize>,
) -> Vec<usize> {
    candidates
        .iter()
        .filter_map(|path| {
            documents
                .get(&DocumentKey {
                    source_set_id: doc.key.source_set_id.clone(),
                    language: doc.key.language.clone(),
                    path: path.clone(),
                })
                .copied()
        })
        .collect()
}
fn relative_path(source: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<_> = source.split('/').collect();
    parts.pop();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod historical_projection_tests;

#[cfg(test)]
mod range_index_tests;

#[cfg(test)]
mod module_path_tests;

#[cfg(test)]
mod lanes_tests;
#[cfg(test)]
mod parallel_tests;

#[cfg(test)]
mod classification_tests;

#[cfg(all(test, feature = "test-support"))]
mod python_names_tests;

#[cfg(all(test, feature = "test-support"))]
mod rust_module_tests;

#[cfg(test)]
mod nested_workspace_tests;

#[cfg(test)]
mod read_pins_tests;

#[cfg(all(test, feature = "test-support"))]
#[test]
fn producer_display_keeps_overlapping_structural_residuals_and_test_membership() {
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;
    let fixture = ReferenceFixture::split();
    let response = fixture.store.evidence_response().unwrap();
    let mut snapshot = response
        .architecture_snapshot(Some(fixture.pin), &mut || Ok(()))
        .unwrap();
    let selection = DisplaySelection {
        paths: &[],
        prefix: None,
        files: None,
        destinations: None,
        test_features: &[],
        sample_limit: 5,
        checkout_partial_files: false,
        completeness: false,
    };
    let rows = response
        .architecture_producer_references(fixture.pin, Default::default(), |_, _| true, &mut || {
            Ok(())
        })
        .unwrap();
    let [row] = rows.as_slice() else {
        panic!("expected the fixture's selected reference")
    };
    let owner = snapshot
        .documents
        .iter_mut()
        .find(|doc| doc.key == row.fact.document)
        .unwrap()
        .declarations
        .iter_mut()
        .find(|decl| Some(&decl.syntax_id) == row.fact.owner_syntax_id.as_ref())
        .unwrap();
    owner.role = DeclarationRole::Test;
    let baseline = project_display(&snapshot, &selection, vec![], &mut || Ok(()))
        .unwrap()
        .data;
    let residual = baseline["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["site"]["spelling"]
                .as_str()
                .is_some_and(|s| s.contains("Something"))
        })
        .expect("the independent structural residual");
    // At the display boundary, put a producer site on the same bytes as that
    // structural residual. It has no proved declaration owner at this span.
    let mut overlapping = row.clone();
    overlapping.fact.range = serde_json::from_value(residual["site"]["range"].clone()).unwrap();
    overlapping.fact.owner_syntax_id = None;
    let display = project_display(
        &snapshot,
        &selection,
        vec![row.clone(), overlapping],
        &mut || Ok(()),
    )
    .unwrap()
    .data;
    assert_eq!(display["unresolved"], baseline["unresolved"]);
    let target_sites = |field: &str| {
        display[field]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|edge| edge["sites"].as_array().unwrap())
            .filter(|site| site["target"]["syntaxId"] == fixture.target.syntax_id)
            .cloned()
            .collect::<Vec<_>>()
    };
    let production = target_sites("production");
    let tests = target_sites("tests");
    assert_eq!(production.len(), 1);
    assert_eq!(production[0]["range"], residual["site"]["range"]);
    assert_eq!(tests.len(), 1);
    assert_eq!(tests[0]["role"], "test");
    assert_eq!(tests[0]["range"], json!(row.fact.range));
}

/// #2183: a folder's producer references parse a file only where an attribute could mark a site,
/// once for both directions, and derive lookup keys only for the rows that are shown.
#[cfg(all(test, feature = "test-support"))]
#[test]
fn display_references_of_many_files_parse_only_what_their_rows_need() {
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;
    let fixture = ReferenceFixture::split();
    let response = fixture.store.evidence_response().unwrap();
    let template = response
        .architecture_producer_references(fixture.pin, Default::default(), |_, _| true, &mut || {
            Ok(())
        })
        .unwrap()
        .remove(0);
    let (state, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let user = "pub struct S;\nimpl S { pub fn user() { target; } }\n";
    std::fs::create_dir(root.path().join("src")).unwrap();
    std::fs::write(root.path().join("src/target.rs"), "pub fn target() {}\n").unwrap();
    for index in 0..12 {
        let text = match index % 3 {
            0 => format!("#[derive(Clone)]\npub struct Plain;\n{user}"),
            1 => format!("#[cfg(test)]\nmod tests {{\n{user}}}\n"),
            _ => format!("#[cfg(feature = \"extra\")]\nmod extra {{\n{user}}}\n"),
        };
        std::fs::write(root.path().join(format!("src/f{index:02}.rs")), text).unwrap();
    }
    // What marks this site comes after it.
    let after = "#![doc = docs::target!()]\n#![cfg(test)]\npub fn other() {}\n";
    std::fs::write(root.path().join("src/f12.rs"), after).unwrap();
    let store = crate::testing::retry_admission(|| {
        crate::store::Store::open_for_tests(state.path(), root.path())
    });
    let (pin, _) = crate::index_coordinator::reconcile_workspace(
        &store,
        &crate::model::IndexOptions::new(root.path().to_owned()),
        &Arc::new(std::sync::atomic::AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    let snapshot = store
        .evidence_response()
        .unwrap()
        .architecture_snapshot(Some(pin), &mut || Ok(()))
        .unwrap();
    let (targets, users): (Vec<_>, Vec<_>) = snapshot
        .documents
        .iter()
        .partition(|doc| doc.key.path == "src/target.rs");
    let rows: Vec<_> = users
        .iter()
        .map(|doc| {
            let start = doc.file.text.find("target").unwrap();
            let mut owners = doc.declarations.iter();
            let owner = owners.find(|decl| decl.name.as_deref() == Some("user"));
            let mut row = template.clone();
            row.fact.document = doc.key.clone();
            row.fact.range =
                serde_json::from_value(json!({"start":start,"end":start + 6})).unwrap();
            row.fact.owner_syntax_id = owner.map(|owner| owner.syntax_id.clone());
            row.fact.target_document = targets[0].key.clone();
            row.fact.target_syntax_id = targets[0].declarations[0].syntax_id.clone();
            row
        })
        .collect();
    assert_eq!(rows.len(), 13);
    // Judged from every file's own syntax, without the quick check.
    let marked: BTreeSet<_> = users
        .iter()
        .zip(&rows)
        .filter(|(doc, row)| {
            let tree = syntax(doc, false, &mut || Ok(())).unwrap().0;
            let (start, end) = (row.fact.range.start, row.fact.range.end);
            let mut work = Work::new(usize::MAX);
            let marks =
                rust::site_marks(doc, &tree, start, end, &mut work, &mut || Ok(())).unwrap();
            marks.test || !marks.features.is_empty()
        })
        .map(|(doc, _)| doc.key.path.clone())
        .collect();
    assert_eq!(marked.len(), 9);
    let members = BTreeSet::from(["src/target.rs".to_owned()]);
    let features = ["extra".to_owned()];
    let mut check = || Ok(());
    let base = {
        let request = parallel_check::RequestCheck::new(&mut check);
        let result = resolve(&snapshot, Sources::all(), MAX_SAMPLE_LIMIT, 1, &request);
        request.result(result).unwrap()
    };
    let read = |documents: &mut DisplayDocuments<_>, destinations| {
        let selection = DisplaySelection {
            paths: &[],
            prefix: None,
            files: None,
            destinations,
            test_features: &features,
            sample_limit: 5,
            checkout_partial_files: false,
            completeness: false,
        };
        let document = |key: &DocumentKey| {
            let found = snapshot.documents.iter().find(|doc| doc.key == *key);
            found.context("document")
        };
        mark_recovered_display_sites(|| {
            base.select_display(
                &selection,
                rows.clone(),
                documents,
                document,
                &mut || Ok(()),
            )
        })
        .unwrap()
        .data
    };
    take_display_parses();
    let whole = read(&mut DisplayDocuments::new(false), Some(&members));
    assert_eq!(take_display_parses(), (5, 13));
    let paths = |data: &Value, field: &str| -> BTreeSet<String> {
        let edges = data[field].as_array().unwrap().iter();
        edges
            .map(|edge| edge["source"]["path"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(paths(&whole, "tests"), marked);
    assert_eq!(paths(&whole, "production").len(), 4);

    let mut documents = DisplayDocuments::new(true);
    read(&mut documents, None);
    let mut incoming = read(&mut documents, Some(&members));
    assert_eq!(
        take_display_parses(),
        (5, 0),
        "one tree for both directions"
    );
    documents.finish();
    assert_eq!(
        documents.documents.len(),
        13,
        "the target itself is not kept"
    );
    documents
        .add_lookup_keys(&mut incoming["production"][0], &mut || Ok(()))
        .unwrap();
    documents
        .add_lookup_keys(&mut incoming["production"][0], &mut || Ok(()))
        .unwrap();
    assert_eq!(take_display_parses(), (0, 1), "only the row that is shown");
    let key = &incoming["production"][0]["sites"][0]["owner"]["stableLookupKey"];
    assert!(
        key.as_str().is_some_and(|key| key.contains("user")),
        "{key}"
    );
    for field in ["production", "tests"] {
        for edge in incoming[field].as_array_mut().unwrap() {
            documents.add_lookup_keys(edge, &mut || Ok(())).unwrap();
        }
    }
    assert_eq!(incoming, whole);
    let mut module = json!({"identity":{"path":"target.rs"}});
    documents
        .add_lookup_keys(&mut module, &mut || Ok(()))
        .unwrap();
    assert_eq!(module, json!({"identity":{"path":"target.rs"}}));
}

/// #1886: a producer's site in an unnamed `function` is shown in what is around that `function`.
#[cfg(all(test, feature = "test-support"))]
#[test]
fn a_producer_site_in_an_unnamed_function_keeps_its_owner() {
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;
    let fixture = ReferenceFixture::split();
    let response = fixture.store.evidence_response().unwrap();
    let mut snapshot = response
        .architecture_snapshot(Some(fixture.pin), &mut || Ok(()))
        .unwrap();
    let selection = DisplaySelection {
        paths: &[],
        prefix: None,
        files: None,
        destinations: None,
        test_features: &[],
        sample_limit: 5,
        checkout_partial_files: false,
        completeness: false,
    };
    let mut rows = response
        .architecture_producer_references(fixture.pin, Default::default(), |_, _| true, &mut || {
            Ok(())
        })
        .unwrap();
    let [row] = rows.as_mut_slice() else {
        panic!("expected the fixture's selected reference")
    };
    let owners = |snapshot: &_, row: &crate::store::mcp_read::McpProducerReference| {
        let shown = project_display(snapshot, &selection, vec![row.clone()], &mut || Ok(()));
        let shown = shown.unwrap().data;
        shown["production"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|edge| edge["sites"].as_array().unwrap())
            .filter(|site| site["target"]["syntaxId"] == fixture.target.syntax_id)
            .map(|site| (site["ownerSyntaxId"].clone(), site["owner"].clone()))
            .collect::<Vec<_>>()
    };
    let before = owners(&snapshot, row);
    assert_eq!(before.len(), 1);
    let doc = snapshot
        .documents
        .iter_mut()
        .find(|doc| doc.key == row.fact.document)
        .unwrap();
    let owner = doc
        .declarations
        .iter()
        .find(|decl| Some(&decl.syntax_id) == row.fact.owner_syntax_id.as_ref())
        .unwrap();
    let mut unnamed = owner.clone();
    unnamed.syntax_id = format!("sid:v1:{}", "f".repeat(32));
    unnamed.ancestors.push(owner.key.clone());
    unnamed.kind = "anonymousFunction".into();
    unnamed.key.kind = unnamed.kind.clone();
    unnamed.key.name = None;
    unnamed.name = None;
    unnamed.name_range = None;
    unnamed.lookup_key = None;
    unnamed.range = row.fact.range.clone();
    unnamed.header.modifiers = vec!["function".into()];
    row.fact.owner_syntax_id = Some(unnamed.syntax_id.clone());
    doc.declarations.push(unnamed);
    assert_eq!(owners(&snapshot, row), before);
}

#[test]
fn explore_context_source_direction_deduplicates_unsampled_membership() {
    let snapshot = parallel_tests::snapshot_of(&[
        (
            "source.js",
            "import { a } from './a.js'; export function run() { a(); }\n",
        ),
        ("a.js", "export function a() {}\n"),
        ("b.js", "export function b() {}\n"),
    ]);
    let mut base = resolve_all(&snapshot, &mut || Ok(())).unwrap();
    let source = base
        .identities
        .iter()
        .position(|identity| identity.path == "source.js")
        .unwrap();
    let targets: BTreeSet<_> = base
        .identities
        .iter()
        .enumerate()
        .filter(|(_, identity)| identity.path != "source.js")
        .map(|(index, _)| Target::Native(index))
        .collect();
    let mut found = (*base.sources[source].take().unwrap()).clone();
    let template = found
        .edges
        .values()
        .flat_map(|edge| edge.calls.iter().chain(&edge.others))
        .next()
        .unwrap()
        .clone();
    found.edges.clear();
    found.coverage.clear();
    found.unresolved.clear();
    found.unresolved_owners.clear();
    found.mapped = 0;
    found.semantic = 0;
    let mut work = Work::new(10_000);
    for ordinal in 0..61 {
        let mut site = template.clone();
        site.ordinal = ordinal;
        site.role = Some(if ordinal % 3 == 0 {
            "test"
        } else {
            "production"
        });
        record_site(
            &mut found,
            site,
            SiteResolution {
                targets: targets.clone(),
                residual: (ordinal == 60).then_some("retained residual"),
                ..SiteResolution::default()
            },
            false,
            1,
            &mut work,
            &mut || Ok(()),
        )
        .unwrap();
    }
    found.shrink_to_fit();
    base.sample_limit = 1;
    base.sources[source] = Some(Arc::new(found));
    let sources = BTreeSet::from(["source.js".into()]);
    let members = BTreeSet::from(["a.js".into(), "b.js".into()]);
    let incoming = base
        .select_incoming(&sources, &members, &[], 1, &mut || Ok(()))
        .unwrap();
    assert_eq!(
        incoming.data["counts"]["mappedSites"], 61,
        "multi-destination sites count once"
    );
    assert_eq!(incoming.data["counts"]["scannedDocuments"], 1);
    assert_eq!(incoming.data["counts"]["semanticSites"], 0);
    assert_eq!(incoming.data["counts"]["unresolvedSites"], 0);
    assert!(incoming.data["unresolved"].as_array().unwrap().is_empty());
    assert_eq!(incoming.data["production"].as_array().unwrap().len(), 2);
    assert_eq!(incoming.data["tests"].as_array().unwrap().len(), 2);
    assert_eq!(incoming.coverage[&("source.js".into(), false)].mapped, 40);
    assert_eq!(incoming.coverage[&("source.js".into(), true)].mapped, 21);
    for field in ["production", "tests"] {
        for edge in incoming.data[field].as_array().unwrap() {
            assert_eq!(edge["sites"].as_array().unwrap().len(), 1);
            assert!(edge["omittedSites"].as_u64().unwrap() > 0);
            assert_eq!(edge["source"]["path"], "source.js");
        }
    }
    let empty = base
        .select_incoming(&BTreeSet::new(), &members, &[], 1, &mut || Ok(()))
        .unwrap();
    assert_eq!(empty.data["counts"]["mappedSites"], 0);
    let one = base
        .select_incoming(
            &sources,
            &BTreeSet::from(["a.js".into()]),
            &[],
            1,
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(one.data["counts"]["mappedSites"], 61);
    let canonical = base.canonical().unwrap();
    Arc::make_mut(base.sources[source].as_mut().unwrap())
        .edges
        .values_mut()
        .next()
        .unwrap()
        .membership[0]
        .0 += 100;
    assert_ne!(
        base.canonical().unwrap(),
        canonical,
        "canonical comparison covers exact membership"
    );
}

#[test]
fn explore_context_source_direction_keeps_checkout_partial_files() {
    let snapshot = parallel_tests::snapshot_of(&[
        (
            "source.js",
            "import { a } from './a.js'; import {readFile} from 'node:fs'; a();\n",
        ),
        ("a.js", "export function a() {}\n"),
    ]);
    let mut base = resolve_all(&snapshot, &mut || Ok(())).unwrap();
    let identity = base
        .identities
        .iter()
        .find(|identity| identity.path == "a.js")
        .unwrap();
    base.partial_files.push(syntax_bounds::PartialFile {
        source_set_id: identity.source_set_id.clone(),
        language: identity.language.clone(),
        path: "a.js".into(),
        reason: "syntax_error",
        range: crate::native_evidence::Range { start: 0, end: 1 },
        subtrees: 1,
    });
    let sources = BTreeSet::from(["source.js".into()]);
    let projected = base
        .select_files(&sources, &[], 5, SiteRules::default(), &mut || Ok(()))
        .unwrap();
    assert_eq!(projected.data["partialFiles"].as_array().unwrap().len(), 1);
    let incoming = base
        .select_incoming(
            &sources,
            &BTreeSet::from(["a.js".into()]),
            &[],
            5,
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(
        incoming.data["partialFiles"],
        projected.data["partialFiles"]
    );
    assert!(
        !projected.data["externalPackages"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        incoming.data["externalPackages"], projected.data["externalPackages"],
        "a selected source retains its structural package descriptors, not external incoming edges"
    );
    assert!(
        incoming.data["production"]
            .as_array()
            .unwrap()
            .iter()
            .all(|edge| edge["target"]["path"] == "a.js")
    );
    let standalone = base
        .select_where(&[], None, Some(&sources), &[], 5, &mut || Ok(()))
        .unwrap();
    assert!(
        standalone.data["partialFiles"]
            .as_array()
            .unwrap()
            .is_empty(),
        "standalone file/prefix scope is unchanged"
    );
}
