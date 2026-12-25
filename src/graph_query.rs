//! Rooted call-graph answers over a pinned snapshot.
//!
//! This is a pure core: it reads through [`GraphSource`] and never touches SQLite. The
//! store reader supplies a source over one admitted snapshot; fixtures and response-byte
//! prefix projection use [`GraphFacts`].
use crate::{
    closures::{Closures, is_closure},
    model::IndexPin,
    native_evidence::{self as native, DocumentKey},
    semantic_evidence::{self as sem, CallBinding, CoverageState, Freshness, Resolution, Target},
};
use anyhow::{Result, anyhow};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::Arc,
};

pub use crate::call_selection::{
    DefaultProducers, DocumentFacts, GraphBudget, GraphDirection, GraphIntegrity, GraphSnapshot,
    GraphSource, HistoryFacts, IncomingFilter, IncomingSite, IncomingVisitor, LANGUAGE_NOTE,
    NO_PRODUCER_NOTE, SemanticDocument, multiple_producers_note,
};
pub(crate) use crate::call_selection::{call_disposition, valid_producer_id};
use crate::call_selection::{call_disposition_at, endpoint_reason, fresh_direct_target, integrity};
pub use crate::model::BoundaryReason;

pub const DEFAULT_DEPTH: u64 = 2;
pub const MAX_DEPTH: u64 = 5;
pub const DEFAULT_MAX_NODES: u64 = 150;
pub const MAX_NODES: u64 = 150;
pub const DEFAULT_MAX_CALLS: u64 = 500;
pub const MAX_CALLS: u64 = 500;

const FACTS_MISS: &str = "store_unavailable: graph facts miss";

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Visit {
    New,
    Seen,
    Boundary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FrontierReason {
    Depth,
    NodeLimit,
    CallLimit,
    Filtered,
    ResponseBytes,
    Evidence,
    /// #1855: a caller graph reached a closure that no named function holds, so nothing
    /// says who runs it; or a callee graph left out the calls of a closure written in a
    /// declaration that isn't its function.
    Closure,
}

/// Declaration order is the contract enum order and the warning sort order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WarningCode {
    CoverageIncomplete,
    StaleEvidence,
    StaleTarget,
    BindingAmbiguous,
    SyntaxOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GraphErrorCode {
    InvalidRequest,
    InvalidRecord,
    InvalidRange,
    InvalidDigest,
    UnsupportedEncoding,
    SourceSetDenied,
    RevisionUnavailable,
    RootMissing,
    ProducerUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GraphError {
    pub code: GraphErrorCode,
    pub message: String,
    #[serde(deserialize_with = "nullable")]
    pub field: Option<String>,
}

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

fn failure(code: GraphErrorCode, field: &str, message: &str) -> GraphError {
    GraphError {
        code,
        message: message.to_string(),
        field: Some(field.to_string()),
    }
}

impl GraphDirection {
    /// The endpoint being expanded (not necessarily the caller of this call).
    pub(crate) fn owner(self, edge: &GraphEdge) -> &str {
        match self {
            Self::Callees => &edge.from,
            Self::Callers => edge.to.as_deref().expect("incoming edge's known callee"),
        }
    }

    fn neighbor(self, edge: &GraphEdge) -> Option<&str> {
        match self {
            Self::Callees => edge.to.as_deref(),
            Self::Callers => (edge.visit != Visit::Boundary).then_some(edge.from.as_str()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GraphRequest {
    pub source_set_id: String,
    pub revision_id: String,
    pub root_syntax_id: String,
    #[serde(deserialize_with = "nullable")]
    pub semantic_producer_id: Option<String>,
    pub depth: u64,
    pub max_nodes: u64,
    pub max_calls: u64,
    #[serde(default)]
    pub include_external: bool,
    #[serde(default)]
    pub include_tests: bool,
    /// The semantic-contract request remains outgoing; MCP adds its own direction echo.
    #[serde(skip)]
    pub direction: GraphDirection,
    /// #851: an MCP `app` filter's files. Expansion to a declaration outside them is
    /// filtered. Never on the wire: the request echo reports the caller's other bounds.
    #[serde(skip)]
    pub app_paths: Option<std::sync::Arc<std::collections::BTreeSet<String>>>,
}

fn is_syntax_id(id: &str) -> bool {
    id.strip_prefix("sid:v1:").is_some_and(|hex| {
        hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

const UNSELECTED_MESSAGE: &str = "No semantic producer was selected; only syntax evidence is used.";

impl GraphRequest {
    /// Rejects out-of-range input as `invalidRequest` naming the field; nothing is clamped.
    pub fn validate(&self) -> std::result::Result<(), GraphError> {
        let invalid = |field: &str, message: &str| {
            Err(failure(GraphErrorCode::InvalidRequest, field, message))
        };
        if self.depth > MAX_DEPTH {
            return invalid("depth", "depth must be between 0 and 5");
        }
        if !(1..=MAX_NODES).contains(&self.max_nodes) {
            return invalid("maxNodes", "maxNodes must be between 1 and 150");
        }
        if self.max_calls > MAX_CALLS {
            return invalid("maxCalls", "maxCalls must be between 0 and 500");
        }
        if self.source_set_id.is_empty() {
            return invalid("sourceSetId", "sourceSetId must not be empty");
        }
        if self.revision_id.is_empty() {
            return invalid("revisionId", "revisionId must not be empty");
        }
        if !is_syntax_id(&self.root_syntax_id) {
            return invalid("rootSyntaxId", "rootSyntaxId must be a syntax ID");
        }
        if self
            .semantic_producer_id
            .as_deref()
            .is_some_and(|id| !valid_producer_id(id))
        {
            return invalid("semanticProducerId", "semanticProducerId must not be empty");
        }
        Ok(())
    }
}

/// The caller-supplied part of a request, before the server fills the snapshot identifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphQuery {
    pub root_syntax_id: String,
    pub semantic_producer_id: Option<String>,
    pub depth: u64,
    pub max_nodes: u64,
    pub max_calls: u64,
    pub include_external: bool,
    pub include_tests: bool,
    /// #851: the files of the apps an `app` argument names.
    pub app_paths: Option<std::sync::Arc<std::collections::BTreeSet<String>>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GraphNode {
    pub declaration: native::Declaration,
    pub depth: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GraphEdge {
    pub call_site_count: u64,
    /// #1852: how many of those sites are in measured macro calls. The MCP projection marks an
    /// edge whose every site is in one; the contract result does not carry the count.
    #[serde(skip)]
    pub macro_call_sites: u64,
    pub call: native::Call,
    pub from: String,
    #[serde(deserialize_with = "nullable")]
    pub to: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub binding: Option<CallBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<crate::model::SemanticProjection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub historical_freshness: Option<Freshness>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_freshness: Option<Freshness>,
    pub visit: Visit,
    pub boundary_reason: BoundaryReason,
}

/// #1855: the named function `from` contains the closure `to`. It is a step of the walk but
/// not a call: the closure may run later, or never. It counts no call site and no level of
/// `depth`. Like a caller edge's `from`, an end that `maxNodes` left out has no node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Contains {
    pub from: String,
    pub to: String,
}

/// The endpoint a contains step goes to from the walk's last node: a callee graph enters the
/// closure, a caller graph leaves it for its function.
fn step_ends(step: &Contains, direction: GraphDirection) -> (&str, &str) {
    match direction {
        GraphDirection::Callees => (&step.from, &step.to),
        GraphDirection::Callers => (&step.to, &step.from),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Frontier {
    pub reason: FrontierReason,
    pub node_id: String,
    #[serde(deserialize_with = "nullable")]
    pub call_id: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub target_id: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub next_ordinal: Option<u64>,
    pub omitted_calls: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary_reason: Option<BoundaryReason>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Warning {
    pub code: WarningCode,
    pub message: String,
    #[serde(deserialize_with = "nullable")]
    pub provenance_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GraphOmitted {
    pub filtered: u64,
    pub call_limit: u64,
    pub response_bytes: u64,
    pub depth: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GraphResult {
    pub request: GraphRequest,
    pub resolved_revision_id: String,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    /// #1855: the steps between closures and the named functions that contain them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contains: Vec<Contains>,
    pub frontier: Vec<Frontier>,
    pub coverage: Vec<sem::Coverage>,
    pub provenance: Vec<sem::Provenance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projected_provenance: Vec<sem::ProjectedEvidence<sem::Provenance>>,
    pub partial: bool,
    pub truncated: bool,
    pub warnings: Vec<Warning>,
    pub omitted: GraphOmitted,
    pub hints: Vec<String>,
    /// Evaluation-only filter hints by owner, retained for frozen prefix projection.
    #[serde(skip)]
    pub filtered_hints: BTreeMap<String, BTreeSet<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub semantic_projections: Vec<crate::model::SemanticProjection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub semantic_documents: Vec<crate::model::DocumentSemanticStatus>,
    /// Evaluation-only (#1701): the nodes whose relation the expansion searched below the
    /// depth bound, in node order. Only their sites belong to the answer.
    #[serde(skip)]
    pub expanded: Vec<String>,
    /// Evaluation-only (#1701): `Some` when the expansion's budget ran out, with the nodes
    /// whose relation it did not finish searching, in node order.
    #[serde(skip)]
    pub interrupted: Option<Vec<String>>,
}

/// In-memory record of every fact one query read.
///
/// In complete mode an absent location, producer or history entry means "not there". In
/// memo mode only a recorded lookup is answered and any other lookup is an error, so a
/// prefix projection can never need SQL.
#[derive(Debug, Clone)]
pub struct GraphFacts {
    snapshot: GraphSnapshot,
    memo: bool,
    pub producers: BTreeMap<String, BTreeSet<String>>,
    /// The per-language default selection the query read, if it read one (#483).
    pub defaults: Option<DefaultProducers>,
    pub locations: BTreeMap<String, Option<DocumentKey>>,
    pub documents: BTreeMap<DocumentKey, Arc<DocumentFacts>>,
    pub history: BTreeMap<(DocumentKey, String), Option<Arc<HistoryFacts>>>,
    /// `None` is an eligible older-basis endpoint; otherwise the boundary it imposes.
    pub projection_endpoints: BTreeMap<(String, DocumentKey, String), Option<BoundaryReason>>,
    /// Each ranked boundary call's [`GraphSource::names_declaration`], by call ID (#778).
    /// In complete mode an absent call names nothing.
    pub named_calls: BTreeMap<String, bool>,
    /// #1701: `Some` when the documents were read lean, with each returned node's
    /// [`GraphSource::declaration_proofs`]. A lookup it lacks is a facts miss.
    pub declaration_proofs: Option<BTreeMap<(DocumentKey, String), Vec<sem::Provenance>>>,
}

impl GraphFacts {
    fn new(snapshot: GraphSnapshot, memo: bool) -> Self {
        Self {
            snapshot,
            memo,
            producers: BTreeMap::new(),
            defaults: None,
            locations: BTreeMap::new(),
            documents: BTreeMap::new(),
            history: BTreeMap::new(),
            projection_endpoints: BTreeMap::new(),
            named_calls: BTreeMap::new(),
            declaration_proofs: None,
        }
    }

    pub fn complete(snapshot: GraphSnapshot) -> Self {
        Self::new(snapshot, false)
    }

    pub fn memo(snapshot: GraphSnapshot) -> Self {
        Self::new(snapshot, true)
    }
}

impl GraphSource for &GraphFacts {
    fn snapshot(&self) -> &GraphSnapshot {
        &self.snapshot
    }

    fn producer_languages(&mut self, producer_id: &str) -> Result<Option<BTreeSet<String>>> {
        match self.producers.get(producer_id) {
            Some(languages) => Ok(Some(languages.clone())),
            None if self.memo => Err(anyhow!(FACTS_MISS)),
            None => Ok(None),
        }
    }

    fn default_producers(&mut self) -> Result<Option<DefaultProducers>> {
        Ok(self.defaults.clone())
    }

    fn locate(&mut self, syntax_id: &str) -> Result<Option<DocumentKey>> {
        match self.locations.get(syntax_id) {
            Some(location) => Ok(location.clone()),
            None if self.memo => Err(anyhow!(FACTS_MISS)),
            None => Ok(None),
        }
    }

    fn document(&mut self, key: &DocumentKey) -> Result<Arc<DocumentFacts>> {
        self.documents
            .get(key)
            .cloned()
            .ok_or_else(|| anyhow!(FACTS_MISS))
    }

    fn projection_endpoint(
        &mut self,
        projection: &crate::model::SemanticProjection,
        producer: &str,
        document: &DocumentKey,
    ) -> Result<Option<BoundaryReason>> {
        let key = (
            producer.to_owned(),
            document.clone(),
            serde_json::to_string(&projection.semantic_basis_pin)?,
        );
        if let Some(eligible) = self.projection_endpoints.get(&key) {
            return Ok(*eligible);
        }
        if self.memo {
            return Err(anyhow!(FACTS_MISS));
        }
        let target = self
            .documents
            .get(document)
            .and_then(|doc| doc.projection.as_ref());
        let eligible = target.is_some_and(|other| {
            other.semantic_status == crate::model::SemanticStatus::OlderBasis
                && other.semantic_basis_pin == projection.semantic_basis_pin
        });
        Ok((!eligible).then(|| endpoint_reason(target)))
    }

    fn history(&mut self, key: &DocumentKey, syntax_id: &str) -> Result<Option<Arc<HistoryFacts>>> {
        match self.history.get(&(key.clone(), syntax_id.to_string())) {
            Some(history) => Ok(history.clone()),
            None if self.memo => Err(anyhow!(FACTS_MISS)),
            None => Ok(None),
        }
    }

    fn names_declaration(&mut self, call: &native::Call) -> Result<bool> {
        match self.named_calls.get(&call.id) {
            Some(named) => Ok(*named),
            None if self.memo => Err(anyhow!(FACTS_MISS)),
            None => Ok(false),
        }
    }

    fn declaration_proofs(
        &mut self,
        key: &DocumentKey,
        syntax_id: &str,
    ) -> Result<Option<Vec<sem::Provenance>>> {
        let Some(proofs) = &self.declaration_proofs else {
            return Ok(None);
        };
        proofs
            .get(&(key.clone(), syntax_id.to_owned()))
            .cloned()
            .map(Some)
            .ok_or_else(|| anyhow!(FACTS_MISS))
    }

    fn check(&mut self) -> Result<()> {
        Ok(())
    }
}

impl GraphSource for GraphFacts {
    fn snapshot(&self) -> &GraphSnapshot {
        &self.snapshot
    }
    fn producer_languages(&mut self, id: &str) -> Result<Option<BTreeSet<String>>> {
        (&*self).producer_languages(id)
    }
    fn default_producers(&mut self) -> Result<Option<DefaultProducers>> {
        (&*self).default_producers()
    }
    fn locate(&mut self, id: &str) -> Result<Option<DocumentKey>> {
        (&*self).locate(id)
    }
    fn document(&mut self, key: &DocumentKey) -> Result<Arc<DocumentFacts>> {
        (&*self).document(key)
    }
    fn projection_endpoint(
        &mut self,
        projection: &crate::model::SemanticProjection,
        producer: &str,
        document: &DocumentKey,
    ) -> Result<Option<BoundaryReason>> {
        (&*self).projection_endpoint(projection, producer, document)
    }
    fn history(&mut self, key: &DocumentKey, id: &str) -> Result<Option<Arc<HistoryFacts>>> {
        (&*self).history(key, id)
    }
    fn names_declaration(&mut self, call: &native::Call) -> Result<bool> {
        (&*self).names_declaration(call)
    }
    fn declaration_proofs(
        &mut self,
        key: &DocumentKey,
        syntax_id: &str,
    ) -> Result<Option<Vec<sem::Provenance>>> {
        (&*self).declaration_proofs(key, syntax_id)
    }
    fn check(&mut self) -> Result<()> {
        Ok(())
    }
}

/// One bounded query answer with its frozen facts, for prefix projection without SQL.
#[derive(Debug, Clone)]
pub struct GraphAnswer {
    pub basis: IndexPin,
    pub requested: GraphRequest,
    pub outcome: std::result::Result<GraphResult, GraphError>,
    pub facts: GraphFacts,
    /// #1687: the store probe `outcome` is scoped with, frozen for its prefixes. It is empty
    /// on the unscoped intermediate, whose reader applies its own probe.
    pub gaps: SiteGaps,
}

impl GraphAnswer {
    /// Projects an ancestor-closed prefix without traversing or resolving the graph again.
    pub fn prefix(&self, edge_count: usize) -> Result<GraphResult> {
        let full = self
            .outcome
            .as_ref()
            .map_err(|e| anyhow!("graph answer rejected: {e}"))?;
        let count = edge_count.min(full.edges.len());
        if count == full.edges.len() {
            return Ok(full.clone());
        }
        let edges = full.edges[..count].to_vec();
        let direction = self.requested.direction;
        let mut retained = BTreeSet::from([self.requested.root_syntax_id.clone()]);
        for edge in &edges {
            if let Some(neighbor) = direction.neighbor(edge) {
                retained.insert(neighbor.to_owned());
            }
        }
        // #1855: a callee prefix keeps the closures its edges start in, whose functions it
        // already holds; a caller prefix keeps the function of each closure it holds.
        let starts: BTreeSet<&str> = edges.iter().map(|edge| edge.from.as_str()).collect();
        let contains: Vec<_> = full
            .contains
            .iter()
            .filter(|step| match direction {
                GraphDirection::Callees => starts.contains(step.to.as_str()),
                GraphDirection::Callers => retained.contains(&step.to),
            })
            .cloned()
            .collect();
        retained.extend(
            contains
                .iter()
                .map(|step| step_ends(step, direction).1.to_owned()),
        );
        let mut nodes: Vec<_> = full
            .nodes
            .iter()
            .filter(|node| retained.contains(&node.declaration.syntax_id))
            .cloned()
            .collect();
        shortest_depths(&mut nodes, &edges, &contains, direction);
        let mut frontier: Vec<_> = full
            .frontier
            .iter()
            .filter(|f| retained.contains(&f.node_id))
            .filter(|f| {
                f.reason != FrontierReason::NodeLimit
                    || f.call_id.is_none()
                    || edges.iter().any(|e| Some(&e.call.id) == f.call_id.as_ref())
            })
            .cloned()
            .collect();
        // A closure's calls are its function's to report (#1855).
        let functions: BTreeMap<&str, &str> = full
            .contains
            .iter()
            .filter(|_| direction == GraphDirection::Callees)
            .map(|step| (step.to.as_str(), step.from.as_str()))
            .collect();
        for edge in &full.edges[count..] {
            let owner = direction.owner(edge);
            let owner = functions.get(owner).copied().unwrap_or(owner);
            if retained.contains(owner) {
                add_omission(
                    &mut frontier,
                    owner,
                    FrontierReason::ResponseBytes,
                    edge.call_site_count,
                );
            }
        }
        let mut facts = &self.facts;
        let (languages, defaults) = match &self.requested.semantic_producer_id {
            Some(id) => (facts.producer_languages(id)?, None),
            None => {
                let defaults = facts.default_producers()?;
                (defaults.as_ref().map(DefaultProducers::languages), defaults)
            }
        };
        let mut result = finish(
            &self.requested,
            &mut facts,
            languages.as_ref(),
            defaults.as_ref(),
            nodes,
            edges,
            contains,
            frontier,
            full.filtered_hints
                .iter()
                .filter(|(owner, _)| retained.contains(*owner))
                .map(|(owner, hints)| (owner.clone(), hints.clone()))
                .collect(),
        )?;
        result.expanded = retained_ids(&full.expanded, &retained);
        result.interrupted = full
            .interrupted
            .as_deref()
            .map(|ids| retained_ids(ids, &retained));
        result.partial |= result.interrupted.is_some();
        // #1687: a prefix reuses the uncut answer's probe.
        result.scope_to_sites(&self.gaps);
        Ok(result)
    }
}

/// The IDs of `ids` that a prefix retains, in order.
fn retained_ids(ids: &[String], retained: &BTreeSet<String>) -> Vec<String> {
    ids.iter()
        .filter(|id| retained.contains(*id))
        .cloned()
        .collect()
}

fn language_name(language: sem::Language) -> &'static str {
    match language {
        sem::Language::Java => "java",
        sem::Language::Rust => "rust",
        sem::Language::Python => "python",
        sem::Language::Javascript => "javascript",
        sem::Language::Typescript => "typescript",
    }
}

type CoverageKey = (String, String, String, String, String);

fn coverage_key(row: &sem::Coverage) -> CoverageKey {
    (
        row.producer_id.clone(),
        row.source_set_id.clone(),
        language_name(row.language).to_string(),
        row.document_path.clone(),
        row.revision_id.clone(),
    )
}

/// #1687: the documents whose unmeasured native source could hold a site of a node the graph
/// expanded, and the first such place (`path`, 1-based line). The store probes them (#1674,
/// #1701); the engine only applies them. A graph evaluated without a probe has none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SiteGaps {
    pub documents: u64,
    pub first: Option<(String, u64)>,
}

impl SiteGaps {
    /// The scoped `coverageIncomplete` warning (warnings-v1, #1687), present only when
    /// unmeasured source could hold `what`.
    pub fn warning(&self, what: &str) -> Option<Warning> {
        let (path, line) = self.first.as_ref()?;
        Some(Warning {
            code: WarningCode::CoverageIncomplete,
            message: unmeasured_message(self.documents, path, *line, what),
            provenance_id: None,
        })
    }
}

/// The message of a scoped `coverageIncomplete` warning (#1674): how many searched documents'
/// unmeasured source could hold `what`, and the first place.
pub fn unmeasured_message(documents: u64, path: &str, line: u64, what: &str) -> String {
    format!(
        "Unmeasured source in {documents} searched {} could hold {what}; first at {path}:{line}",
        if documents == 1 {
            "document"
        } else {
            "documents"
        }
    )
}

/// What a scoped `coverageIncomplete` says a gap could hold, in a call graph's answer.
pub const GRAPH_GAP: &str = "a site of this answer";

/// `warnings` with the scoped `coverageIncomplete` added first, its place in the contract
/// order (the first code, with null provenance).
fn with_gaps(mut warnings: Vec<Warning>, gaps: &SiteGaps, what: &str) -> Vec<Warning> {
    if let Some(warning) = gaps.warning(what) {
        warnings.insert(0, warning);
    }
    warnings
}

impl GraphResult {
    /// #1687: this answer's `partial` and `warnings` once the unmeasured source that could hold
    /// a site of an expanded node is known. The engine's own labels are the no-gap case.
    pub fn scoped(&self, gaps: &SiteGaps) -> (bool, Vec<Warning>) {
        (
            self.partial || gaps.documents > 0,
            with_gaps(self.warnings.clone(), gaps, GRAPH_GAP),
        )
    }

    /// Applies [`Self::scoped`] in place.
    pub fn scope_to_sites(&mut self, gaps: &SiteGaps) {
        (self.partial, self.warnings) = self.scoped(gaps);
    }
}

/// The producer evidence of a document, or `None` when it carries none by design.
pub(crate) fn semantic<'a>(
    scope: Option<&BTreeSet<String>>,
    doc: &'a DocumentFacts,
) -> Result<Option<&'a SemanticDocument>> {
    scoped_semantic(
        scope,
        &doc.key,
        doc.semantic.as_ref(),
        doc.projection.as_ref(),
    )
}

/// [`semantic`] of a document's (or one call's) `semantic` evidence and `projection`.
fn scoped_semantic<'a>(
    scope: Option<&BTreeSet<String>>,
    key: &DocumentKey,
    semantic: Option<&'a SemanticDocument>,
    projection: Option<&crate::model::SemanticProjection>,
) -> Result<Option<&'a SemanticDocument>> {
    let Some(scope) = scope else {
        return Ok(None);
    };
    if !scope.contains(&key.language) {
        return Ok(None);
    }
    match semantic {
        Some(semantic) => Ok(Some(semantic)),
        None if projection.is_some_and(|projection| projection.semantic_status.is_pending()) => {
            Ok(None)
        }
        None => Err(integrity("missing producer coverage tuple")),
    }
}

/// What a graph request reads: the root's document, the default producers when the request
/// names none, and the languages with producer evidence.
type Scope = (
    DocumentKey,
    Option<DefaultProducers>,
    Option<BTreeSet<String>>,
);

/// Checks the request against the snapshot and resolves its root and producer scope. The inner
/// error is a contract failure.
fn resolve_scope(
    request: &GraphRequest,
    source: &mut dyn GraphSource,
) -> Result<std::result::Result<Scope, GraphError>> {
    if let Err(e) = request.validate() {
        return Ok(Err(e));
    }
    let snapshot = source.snapshot();
    if request.source_set_id != snapshot.source_set_id {
        return Ok(Err(failure(
            GraphErrorCode::SourceSetDenied,
            "sourceSetId",
            "source set is not admitted for this graph request",
        )));
    }
    if request.revision_id != snapshot.revision_id {
        return Ok(Err(failure(
            GraphErrorCode::RevisionUnavailable,
            "revisionId",
            "revision is not available for this graph request",
        )));
    }
    let Some(root_document) = source.locate(&request.root_syntax_id)? else {
        return Ok(Err(failure(
            GraphErrorCode::RootMissing,
            "rootSyntaxId",
            "Call graph root not found in the admitted snapshot",
        )));
    };
    let mut defaults = None;
    let scope = match &request.semantic_producer_id {
        None => {
            defaults = source.default_producers()?;
            defaults.as_ref().map(DefaultProducers::languages)
        }
        Some(producer) => match source.producer_languages(producer)? {
            Some(languages) => Some(languages),
            None => {
                return Ok(Err(failure(
                    GraphErrorCode::ProducerUnavailable,
                    "semanticProducerId",
                    "Semantic producer not published for the admitted revision",
                )));
            }
        },
    };
    Ok(Ok((root_document, defaults, scope)))
}

/// Evaluates one rooted graph request. The outer error covers read failures, aborts and
/// [`GraphIntegrity`]; the inner one is a contract failure.
pub fn evaluate(
    request: &GraphRequest,
    source: &mut dyn GraphSource,
) -> Result<std::result::Result<GraphResult, GraphError>> {
    let (root_document, defaults, scope) = match resolve_scope(request, source)? {
        Ok(resolved) => resolved,
        Err(e) => return Ok(Err(e)),
    };
    let scope = scope.as_ref();

    let root = source
        .document(&root_document)?
        .declarations
        .get(&request.root_syntax_id)
        .cloned()
        .ok_or_else(|| integrity("root declaration missing from located document"))?;
    let mut expansion = Expansion::new(request, root);
    expansion.run(request, source, scope)?;
    shortest_depths(
        &mut expansion.nodes,
        &expansion.edges,
        &expansion.contains,
        request.direction,
    );
    let in_order = |set: &BTreeSet<String>, member: bool| -> Vec<String> {
        expansion
            .nodes
            .iter()
            .map(|node| &node.declaration.syntax_id)
            .filter(|id| set.contains(*id) == member)
            .cloned()
            .collect()
    };
    let expanded = in_order(&expansion.expanded, true);
    let interrupted = expansion
        .interrupted
        .then(|| in_order(&expansion.inspected, false));
    let mut result = finish(
        request,
        source,
        scope,
        defaults.as_ref(),
        expansion.nodes,
        expansion.edges,
        expansion.contains,
        expansion.frontier,
        expansion.filtered_hints,
    )?;
    result.expanded = expanded;
    // #1687: a deadline cut leaves relations unsearched, so the answer is partial.
    result.partial |= interrupted.is_some();
    result.interrupted = interrupted;
    Ok(Ok(result))
}

/// The working state of one bounded best-first expansion from the root.
struct Expansion {
    nodes: Vec<GraphNode>,
    admitted: BTreeSet<String>,
    // Declarations admitted only as a dispatch boundary's target (#557): never expanded.
    declared_only: BTreeSet<String>,
    edges: Vec<GraphEdge>,
    contains: Vec<Contains>,
    /// The closures of each document whose nodes the walk reached (#1855).
    closures: BTreeMap<DocumentKey, Arc<Closures>>,
    frontier: Vec<Frontier>,
    filtered_hints: BTreeMap<String, BTreeSet<String>>,
    pending: Vec<Candidate>,
    /// The next node of `nodes` to inspect.
    head: usize,
    /// The nodes whose inspection finished (#1701).
    inspected: BTreeSet<String>,
    /// The inspected nodes whose relation was searched below the depth bound (#1701).
    expanded: BTreeSet<String>,
    /// The owners whose calls a callee graph has read: nodes and closures in them (#1855).
    read: BTreeSet<String>,
    /// Each inspected node with the closures written in it that aren't its own, and each
    /// closure's calls (#1855).
    left_out: Vec<(String, Vec<(String, u64)>)>,
    /// Whether the expansion's budget ran out (#1701).
    interrupted: bool,
}

impl Expansion {
    fn new(request: &GraphRequest, root: native::Declaration) -> Self {
        Self {
            nodes: vec![GraphNode {
                declaration: root,
                depth: 0,
            }],
            admitted: BTreeSet::from([request.root_syntax_id.clone()]),
            declared_only: BTreeSet::new(),
            edges: Vec::new(),
            contains: Vec::new(),
            closures: BTreeMap::new(),
            frontier: Vec::new(),
            filtered_hints: BTreeMap::new(),
            pending: Vec::new(),
            head: 0,
            inspected: BTreeSet::new(),
            expanded: BTreeSet::new(),
            read: BTreeSet::new(),
            left_out: Vec::new(),
            interrupted: false,
        }
    }

    /// [`Self::expand`], stopped where it is when the source's budget runs out (#1701). Every
    /// admission follows the inspection of every admitted node, so the edges admitted by then
    /// are exactly the first edges of the uncut answer; pending candidates are dropped.
    fn run(
        &mut self,
        request: &GraphRequest,
        source: &mut dyn GraphSource,
        scope: Option<&BTreeSet<String>>,
    ) -> Result<()> {
        match self.expand(request, source, scope) {
            Err(error) if error.is::<GraphBudget>() => {
                self.interrupted = true;
                self.pending.clear();
            }
            outcome => outcome?,
        }
        self.say_left_out();
        Ok(())
    }

    /// #1855: after the walk, one `closure` row for each node that holds closure calls the
    /// walk never read. A call counts once, for the first such node.
    fn say_left_out(&mut self) {
        for (node_id, closures) in std::mem::take(&mut self.left_out) {
            let calls = closures
                .into_iter()
                .filter(|(closure, _)| self.read.insert(closure.clone()))
                .map(|(_, calls)| calls)
                .sum();
            add_omission(&mut self.frontier, &node_id, FrontierReason::Closure, calls);
        }
    }

    /// Marks the node being inspected as finished, and as expanded when its relation was
    /// searched below the depth bound.
    fn inspected(&mut self, node_id: &str, expanded: bool) {
        self.inspected.insert(node_id.to_owned());
        if expanded {
            self.expanded.insert(node_id.to_owned());
        }
    }

    /// Inspects every admitted owner, then admits the best pending candidate, until none is left.
    fn expand(
        &mut self,
        request: &GraphRequest,
        source: &mut dyn GraphSource,
        scope: Option<&BTreeSet<String>>,
    ) -> Result<()> {
        if request.direction == GraphDirection::Callers {
            self.leave_closure(request, source, 0)?;
        }
        loop {
            // Each admitted owner is inspected once. Only the best remaining edge groups
            // are kept; discarded candidates contribute measured-site omissions immediately.
            while self.head < self.nodes.len() {
                match request.direction {
                    GraphDirection::Callees => self.inspect_owner(request, source, scope)?,
                    GraphDirection::Callers => self.inspect_callers(request, source, scope)?,
                }
            }
            if self.pending.is_empty() {
                return Ok(());
            }
            self.admit(request, source)?;
        }
    }

    /// `doc`'s closures, read once per walk.
    fn closures(
        &mut self,
        doc: &DocumentFacts,
        source: &mut dyn GraphSource,
    ) -> Result<Arc<Closures>> {
        if let Some(closures) = self.closures.get(&doc.key) {
            return Ok(closures.clone());
        }
        let closures = Arc::new(Closures::new(doc.declarations.values(), &mut || {
            Ok(source.source_bytes(&doc.key)?.map(Into::into))
        })?);
        self.closures.insert(doc.key.clone(), closures.clone());
        Ok(closures)
    }

    /// #1855: when the caller graph's `node` is a closure, continues at the named function that
    /// contains it, at the same depth: no call names a closure, so its own callers are none. A
    /// closure that no named function holds stops the walk there, and says so.
    fn leave_closure(
        &mut self,
        request: &GraphRequest,
        source: &mut dyn GraphSource,
        node: usize,
    ) -> Result<()> {
        let GraphNode { declaration, depth } = &self.nodes[node];
        if !is_closure(declaration) {
            return Ok(());
        }
        let (id, depth) = (declaration.syntax_id.clone(), *depth);
        let doc = source.document(&declaration.document)?;
        let closures = self.closures(&doc, source)?;
        let mut stop = |reason, target_id| {
            self.frontier.push(Frontier {
                reason,
                node_id: id.clone(),
                call_id: None,
                target_id,
                next_ordinal: None,
                omitted_calls: 0,
                boundary_reason: None,
            });
        };
        let Some(function) = closures.function(&id) else {
            stop(FrontierReason::Closure, None);
            return Ok(());
        };
        if !self.admitted.contains(function) {
            if self.nodes.len() as u64 == request.max_nodes {
                stop(FrontierReason::NodeLimit, Some(function.to_owned()));
            } else {
                let declaration = doc
                    .declarations
                    .get(function)
                    .cloned()
                    .ok_or_else(|| integrity("containing function missing from document"))?;
                self.admitted.insert(function.to_owned());
                self.nodes.push(GraphNode { declaration, depth });
            }
        }
        self.contains.push(Contains {
            from: function.to_owned(),
            to: id,
        });
        Ok(())
    }

    /// #1855: before a callee graph's edge that starts in a closure of the inspected function,
    /// records the contains step and admits the closure, at the function's depth. Its calls
    /// were inspected with the function's. Returns whether the node limit allowed it.
    fn enter_closure(
        &mut self,
        request: &GraphRequest,
        source: &mut dyn GraphSource,
        candidate: &Candidate,
    ) -> Result<bool> {
        let id = &candidate.edge.from;
        if request.direction != GraphDirection::Callees
            || *id == candidate.owner
            || self.admitted.contains(id)
        {
            return Ok(true);
        }
        if !self.contains.iter().any(|step| step.to == *id) {
            self.contains.push(Contains {
                from: candidate.owner.clone(),
                to: id.clone(),
            });
        }
        if self.nodes.len() as u64 == request.max_nodes {
            self.frontier.push(Frontier {
                reason: FrontierReason::NodeLimit,
                node_id: candidate.owner.clone(),
                call_id: Some(candidate.edge.call.id.clone()),
                target_id: Some(id.clone()),
                next_ordinal: None,
                omitted_calls: 0,
                boundary_reason: None,
            });
            return Ok(false);
        }
        let declaration = source
            .document(&candidate.owner_document)?
            .declarations
            .get(id)
            .cloned()
            .ok_or_else(|| integrity("closure missing from its function's document"))?;
        self.admitted.insert(id.clone());
        self.inspected(id, true);
        self.nodes.push(GraphNode {
            declaration,
            depth: candidate.owner_depth,
        });
        Ok(true)
    }

    /// Inspects the next admitted owner: its calls, those of the closures it contains included
    /// (#1855), in source order, become pending candidates, filtered omissions or call-limit
    /// omissions.
    fn inspect_owner(
        &mut self,
        request: &GraphRequest,
        source: &mut dyn GraphSource,
        scope: Option<&BTreeSet<String>>,
    ) -> Result<()> {
        source.check()?;
        let node = &self.nodes[self.head];
        let node_id = node.declaration.syntax_id.clone();
        let node_depth = node.depth;
        let node_role = node.declaration.role;
        let document = node.declaration.document.clone();
        self.head += 1;
        // A closure's calls were inspected with its function's.
        if self.inspected.contains(&node_id) {
            return Ok(());
        }
        if self.declared_only.contains(&node_id) {
            self.inspected(&node_id, false);
            return Ok(());
        }
        let doc = source.document(&document)?;
        let closures = self.closures(&doc, source)?;
        // A root closure's calls were read before its function's.
        let owners: Vec<_> = std::iter::once(node_id.as_str())
            .chain(closures.within(&node_id))
            .filter(|owner| self.read.insert((*owner).to_owned()))
            .collect();
        let mut local: Vec<_> = owners
            .into_iter()
            .filter_map(|owner| doc.calls.get(owner))
            .flatten()
            .collect();
        let left_out: Vec<_> = closures
            .left_out(&node_id)
            .filter_map(|id| Some((id.to_owned(), doc.calls.get(id)?.len() as u64)))
            .collect();
        if !left_out.is_empty() {
            self.left_out.push((node_id.clone(), left_out));
        }
        local.sort_by_key(|call| {
            (
                &call.document.path,
                call.range.start,
                call.range.end,
                &call.id,
            )
        });
        if node_depth == request.depth {
            if !local.is_empty() {
                add_omission(
                    &mut self.frontier,
                    &node_id,
                    FrontierReason::Depth,
                    local.len() as u64,
                );
            }
            self.inspected(&node_id, false);
            return Ok(());
        }
        let node_test = node_role == native::DeclarationRole::Test;
        let semantic = semantic(scope, &doc)?;
        for call in local {
            source.check_work()?;
            // Only the requested root's own test role never suppresses its calls.
            let owner_test = if node_test {
                node_id != request.root_syntax_id
            } else {
                doc.declarations
                    .get(&call.owner_syntax_id)
                    .is_some_and(|owner| owner.role == native::DeclarationRole::Test)
            };
            let class = classify(request, source, &doc, semantic, owner_test, call)?;
            if self.filtered(request, &node_id, &class) {
                continue;
            }
            let group = group_key(&class)?;
            if let Some(existing) = self.pending.iter_mut().find(|candidate| {
                candidate.edge.from == call.owner_syntax_id
                    && group.is_some()
                    && candidate.group == group
            }) {
                existing.edge.call_site_count += 1;
                existing.edge.macro_call_sites += macro_site(&doc, call);
                continue;
            }
            let rank = rank(&class, call, source)?;
            let CallClass {
                selected,
                reason,
                exact_target,
                ..
            } = class;
            self.offer(
                Candidate {
                    rank,
                    owner: node_id.clone(),
                    source: node_id.clone(),
                    owner_depth: node_depth,
                    owner_document: doc.key.clone(),
                    group,
                    target: matches!(reason, BoundaryReason::None | BoundaryReason::Dispatch)
                        .then_some(exact_target)
                        .flatten()
                        .map(|(id, key)| (id.clone(), key.clone())),
                    edge: GraphEdge {
                        call_site_count: 1,
                        macro_call_sites: macro_site(&doc, call),
                        call: call.clone(),
                        from: call.owner_syntax_id.clone(),
                        to: None,
                        binding: selected.map(|(b, _)| b.clone()),
                        projection: semantic.and_then(|s| s.projection.clone()),
                        historical_freshness: selected.map(|(_, p)| p.freshness),
                        effective_freshness: selected.map(|(_, p)| {
                            semantic
                                .and_then(|s| s.projection.as_ref())
                                .map_or(p.freshness, |projection| {
                                    projection.effective_freshness(p.freshness)
                                })
                        }),
                        visit: Visit::Boundary,
                        boundary_reason: reason,
                    },
                },
                request.max_calls,
            );
        }
        self.inspected(&node_id, true);
        Ok(())
    }

    /// Inspects the next admitted node's callers: the native name matches that
    /// `trellis_incoming_calls` lists. The `includeTests` and `app` filters and the depth
    /// frontier use each match's stored caller role and path, so a match they remove is
    /// counted without reading its document's evidence.
    fn inspect_callers(
        &mut self,
        request: &GraphRequest,
        source: &mut dyn GraphSource,
        scope: Option<&BTreeSet<String>>,
    ) -> Result<()> {
        source.check()?;
        let node = self.nodes[self.head].clone();
        self.head += 1;
        let target = &node.declaration;
        let target_id = &target.syntax_id;
        // Candidate sites the filters remove, counted by (test, outside app).
        let mut removed = BTreeMap::<(bool, bool), u64>::new();
        let mut admit = |path: &str, role: native::DeclarationRole| {
            let test = role == native::DeclarationRole::Test;
            let outside_app = request
                .app_paths
                .as_ref()
                .is_some_and(|files| !files.contains(path));
            if (test && !request.include_tests) || outside_app {
                *removed.entry((test, outside_app)).or_default() += 1;
                return false;
            }
            true
        };
        if node.depth == request.depth {
            // Like the callee frontier's unread calls, the caller frontier counts the
            // unexpanded candidate sites the filters keep, without proving their bindings.
            // The sites the filters remove are counted as filtered, with their hints.
            let mut sites = 0;
            source.visit_incoming(
                target,
                &mut |path, role| {
                    if admit(path, role) {
                        sites += 1;
                    }
                    false
                },
                &mut |_, _| Ok(()),
            )?;
            self.filter_removed(request, target_id, removed);
            add_omission(&mut self.frontier, target_id, FrontierReason::Depth, sites);
            self.inspected(target_id, false);
            return Ok(());
        }
        let doc = source.document(&target.document)?;
        let reason = match &doc.projection {
            Some(projection) if projection.semantic_status.is_pending() => {
                Some(BoundaryReason::pending(projection.semantic_status))
            }
            Some(_) => Some(BoundaryReason::Stale),
            None => {
                let covered = semantic(scope, &doc)?.is_some_and(|semantic| {
                    matches!(
                        semantic.coverage.state,
                        CoverageState::Complete | CoverageState::Partial
                    )
                });
                (!covered).then_some(BoundaryReason::MissingEvidence)
            }
        };
        if let Some(reason) = reason {
            // Without current target evidence, zero known sites cannot establish absence.
            self.cut_evidence(target_id, reason, 0);
        }
        source.visit_incoming(target, &mut admit, &mut |source, site| {
            let semantic = scoped_semantic(
                scope,
                &site.document,
                site.semantic.as_ref(),
                site.projection.as_ref(),
            )?;
            let disposition = call_disposition_at(semantic, &site.call_id, &site.document, source)?;
            let historical = disposition.selected.map(|(_, proof)| proof.freshness);
            let effective = historical.map(|freshness| {
                site.projection.as_ref().map_or(freshness, |projection| {
                    projection.effective_freshness(freshness)
                })
            });
            // #1617: a fresh external binding proves a target outside the repository, as a
            // fresh binding elsewhere proves another declaration: not a caller, and not a cut.
            if disposition.boundary_reason == BoundaryReason::External
                && effective == Some(Freshness::Fresh)
            {
                return Ok(());
            }
            let proven_target = fresh_direct_target(
                disposition.boundary_reason,
                effective.unwrap_or(Freshness::Stale),
                disposition.exact_target.map(|(id, _)| id.as_str()),
            );
            if proven_target.is_some_and(|id| id != target_id) {
                return Ok(());
            }
            if proven_target.is_none() {
                let reason = match disposition.boundary_reason {
                    BoundaryReason::None => BoundaryReason::Stale,
                    BoundaryReason::MissingEvidence => site
                        .projection
                        .as_ref()
                        .filter(|projection| projection.semantic_status.is_pending())
                        .map_or(BoundaryReason::MissingEvidence, |projection| {
                            BoundaryReason::pending(projection.semantic_status)
                        }),
                    reason => reason,
                };
                self.cut_evidence(target_id, reason, 1);
                return Ok(());
            }
            // A proven caller: its document holds the node, the edge and, merged into it by a
            // lean source, this call's evidence (#1701).
            let doc = source.site_document(site)?;
            let caller = doc.declarations.get(&site.caller_id);
            let call = doc
                .calls
                .get(&site.caller_id)
                .and_then(|calls| calls.get(site.ordinal));
            let (Some(caller), Some(call)) = (caller, call) else {
                return Err(integrity("incoming graph call or caller absent"));
            };
            if caller.role != site.role || call.id != site.call_id {
                return Err(integrity("incoming graph call or caller proof mismatch"));
            }
            let class = CallClass {
                selected: disposition.selected,
                reason: disposition.boundary_reason,
                exact_target: disposition.exact_target,
                external: false,
                test: caller.role == native::DeclarationRole::Test,
                outside_app: false,
            };
            let group = group_key(&class)?;
            if let Some(existing) = self.pending.iter_mut().find(|candidate| {
                candidate.edge.to.as_ref() == Some(target_id)
                    && candidate.edge.from == caller.syntax_id
                    && group.is_some()
                    && candidate.group == group
            }) {
                existing.edge.call_site_count += 1;
                existing.edge.macro_call_sites += macro_site(&doc, call);
                return Ok(());
            }
            self.offer(
                Candidate {
                    rank: 0,
                    owner: target_id.clone(),
                    source: caller.syntax_id.clone(),
                    owner_depth: node.depth,
                    owner_document: (*caller.document).clone(),
                    group,
                    target: Some((caller.syntax_id.clone(), (*caller.document).clone())),
                    edge: GraphEdge {
                        call_site_count: 1,
                        macro_call_sites: macro_site(&doc, call),
                        call: call.clone(),
                        from: caller.syntax_id.clone(),
                        to: Some(target_id.clone()),
                        binding: disposition.selected.map(|(binding, _)| binding.clone()),
                        projection: site.projection.clone(),
                        historical_freshness: historical,
                        effective_freshness: effective,
                        visit: Visit::Boundary,
                        boundary_reason: BoundaryReason::None,
                    },
                },
                request.max_calls,
            );
            Ok(())
        })?;
        self.filter_removed(request, target_id, removed);
        self.inspected(target_id, true);
        Ok(())
    }

    /// Records the candidate caller sites that the `includeTests` and `app` filters removed
    /// from `node_id`'s stored name matches, as `filtered` omissions with their hints.
    fn filter_removed(
        &mut self,
        request: &GraphRequest,
        node_id: &str,
        removed: BTreeMap<(bool, bool), u64>,
    ) {
        for ((test, outside_app), count) in removed {
            add_omission(&mut self.frontier, node_id, FrontierReason::Filtered, count);
            let hints = self.filtered_hints.entry(node_id.to_string()).or_default();
            if outside_app {
                hints.insert("app".to_string());
            }
            if test && !request.include_tests {
                hints.insert("includeTests".to_string());
            }
        }
    }

    fn cut_evidence(&mut self, node_id: &str, reason: BoundaryReason, count: u64) {
        if let Some(existing) = self.frontier.iter_mut().find(|f| {
            f.reason == FrontierReason::Evidence
                && f.node_id == node_id
                && f.boundary_reason == Some(reason)
        }) {
            existing.omitted_calls += count;
        } else {
            self.frontier.push(Frontier {
                reason: FrontierReason::Evidence,
                node_id: node_id.to_owned(),
                call_id: None,
                target_id: None,
                next_ordinal: None,
                omitted_calls: count,
                boundary_reason: Some(reason),
            });
        }
    }

    /// Records a call that the request filters out, with the hint that would include it.
    /// Returns whether the call was filtered.
    fn filtered(&mut self, request: &GraphRequest, node_id: &str, class: &CallClass<'_>) -> bool {
        let CallClass {
            external,
            test,
            outside_app,
            ..
        } = *class;
        if (external && !request.include_external)
            || (test && !request.include_tests)
            || outside_app
        {
            add_omission(&mut self.frontier, node_id, FrontierReason::Filtered, 1);
            let hints = self.filtered_hints.entry(node_id.to_string()).or_default();
            if outside_app {
                hints.insert("app".to_string());
            }
            if external && !request.include_external {
                hints.insert("includeExternal".to_string());
            }
            if test && !request.include_tests {
                hints.insert("includeTests".to_string());
            }
            return true;
        }
        false
    }

    /// Adds a candidate in rank order. Past the call limit, the last one is discarded and
    /// counted as a call-limit omission of its owner.
    fn offer(&mut self, candidate: Candidate, max_calls: u64) {
        self.pending.push(candidate);
        self.pending.sort_by(|a, b| a.key().cmp(&b.key()));
        if self.pending.len() > (max_calls as usize).saturating_sub(self.edges.len()) {
            let discarded = self.pending.pop().expect("one pending candidate");
            add_omission(
                &mut self.frontier,
                &discarded.owner,
                FrontierReason::CallLimit,
                discarded.edge.call_site_count,
            );
        }
    }

    /// Admits the best pending candidate as an edge, and its target as a node when it is new
    /// and the node limit allows.
    fn admit(&mut self, request: &GraphRequest, source: &mut dyn GraphSource) -> Result<()> {
        let mut candidate = self.pending.remove(0);
        let direction = request.direction;
        // A dispatch boundary shows its exact declaration as its target and stays a boundary:
        // no fan-out, no expansion (#557). It ranks after every eligible edge, so no later
        // edge can need to expand a declaration admitted this way.
        let boundary = candidate.edge.boundary_reason == BoundaryReason::Dispatch;
        if !self.enter_closure(request, source, &candidate)? {
            if candidate.edge.boundary_reason == BoundaryReason::None {
                candidate.edge.boundary_reason = BoundaryReason::NodeLimit;
            }
            self.edges.push(candidate.edge);
            return Ok(());
        }
        if let Some((id, key)) = candidate.target {
            if self.admitted.contains(&id) {
                if direction == GraphDirection::Callees {
                    candidate.edge.to = Some(id);
                }
                if !boundary {
                    candidate.edge.visit = Visit::Seen;
                }
            } else if self.nodes.len() as u64 == request.max_nodes {
                if boundary {
                    self.edges.push(candidate.edge);
                    return Ok(());
                }
                candidate.edge.boundary_reason = BoundaryReason::NodeLimit;
                self.frontier.push(Frontier {
                    reason: FrontierReason::NodeLimit,
                    node_id: candidate.owner,
                    call_id: Some(candidate.edge.call.id.clone()),
                    target_id: Some(id),
                    next_ordinal: None,
                    omitted_calls: 0,
                    boundary_reason: None,
                });
            } else {
                let declaration = source
                    .document(&key)?
                    .declarations
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| integrity("target declaration missing from document"))?;
                self.admitted.insert(id.clone());
                self.nodes.push(GraphNode {
                    declaration,
                    depth: candidate.owner_depth + 1,
                });
                if direction == GraphDirection::Callees {
                    candidate.edge.to = Some(id.clone());
                }
                if boundary {
                    self.declared_only.insert(id);
                } else {
                    candidate.edge.visit = Visit::New;
                }
                if direction == GraphDirection::Callers {
                    self.leave_closure(request, source, self.nodes.len() - 1)?;
                }
            }
        }
        self.edges.push(candidate.edge);
        Ok(())
    }
}

/// One call occurrence of an inspected owner, classified before grouping and ranking.
#[derive(Clone, Copy)]
struct CallClass<'a> {
    selected: Option<(&'a CallBinding, &'a sem::Provenance)>,
    reason: BoundaryReason,
    exact_target: Option<(&'a String, &'a DocumentKey)>,
    external: bool,
    test: bool,
    outside_app: bool,
}

fn classify<'a>(
    request: &GraphRequest,
    source: &mut dyn GraphSource,
    doc: &'a DocumentFacts,
    semantic: Option<&'a SemanticDocument>,
    owner_test: bool,
    call: &native::Call,
) -> Result<CallClass<'a>> {
    let disposition = call_disposition(semantic, call, source)?;
    let selected = disposition.selected;
    let reason = if let Some(projection) = doc
        .projection
        .as_ref()
        .filter(|projection| semantic.is_none() && projection.semantic_status.is_pending())
    {
        BoundaryReason::pending(projection.semantic_status)
    } else {
        disposition.boundary_reason
    };
    let exact_target = disposition.exact_target;
    let external = selected.is_some_and(|(b, _)| b.resolution == Resolution::External);
    let target_role = exact_target
        .map(|(id, key)| source.declaration_role(key, id))
        .transpose()?;
    let test = owner_test || target_role == Some(native::DeclarationRole::Test);
    let outside_app = request
        .app_paths
        .as_ref()
        .is_some_and(|files| exact_target.is_some_and(|(_, key)| !files.contains(&key.path)));
    Ok(CallClass {
        selected,
        reason,
        exact_target,
        external,
        test,
        outside_app,
    })
}

/// #1852: one when the parser read `call` from the token tree of a macro call, else zero.
fn macro_site(doc: &DocumentFacts, call: &native::Call) -> u64 {
    u64::from(crate::native_evidence::in_macro_expansion(
        &doc.macro_expansions,
        &call.range,
    ))
}

/// The grouping identity of a call with an exact target: calls of one owner with the same key
/// are one edge.
fn group_key(class: &CallClass<'_>) -> Result<Option<String>> {
    let CallClass {
        selected,
        reason,
        exact_target,
        external,
        test,
        ..
    } = *class;
    Ok(if exact_target.is_some() {
        selected
            .map(|(b, proof)| {
                serde_json::to_string(&(
                    &b.resolution,
                    &b.declared_target,
                    &b.candidates,
                    &b.dispatch,
                    &b.possible_dispatch,
                    b.possible_dispatch_complete,
                    b.stale_target,
                    &b.provenance_id,
                    &b.join.status,
                    &b.join.diagnostic,
                    proof,
                    reason,
                    external,
                    test,
                ))
            })
            .transpose()?
    } else {
        None
    })
}

fn rank(class: &CallClass<'_>, call: &native::Call, source: &mut dyn GraphSource) -> Result<u8> {
    let CallClass {
        selected,
        reason,
        external,
        ..
    } = *class;
    // #778 (owner-ratified 2026-11-07): semantic bindings take precedence, so a
    // bound boundary keeps the third rank. Only an unbound call is ordered by
    // name: one whose callee names a declaration in the snapshot (likely the
    // project's own) ranks before those that name none (constructors,
    // standard-library methods).
    Ok(if reason == BoundaryReason::None {
        0
    } else if external {
        1
    } else if selected.is_some() || source.names_declaration(call)? {
        2
    } else {
        3
    })
}

struct Candidate {
    rank: u8,
    /// The inspected node, whose omissions count this call: a closure's function (#1855).
    owner: String,
    /// Whose calls rank together, in source order: the inspected function in a callee graph,
    /// its closures' calls included, and the caller in a caller graph.
    source: String,
    owner_depth: u64,
    owner_document: DocumentKey,
    group: Option<String>,
    target: Option<(String, DocumentKey)>,
    edge: GraphEdge,
}

impl Candidate {
    fn key(&self) -> (u8, u64, &DocumentKey, &str, &str, usize, usize, &str) {
        (
            self.rank,
            self.owner_depth,
            &self.owner_document,
            &self.source,
            &self.edge.call.document.path,
            self.edge.call.range.start,
            self.edge.call.range.end,
            &self.edge.call.id,
        )
    }
}

fn add_omission(frontier: &mut Vec<Frontier>, node_id: &str, reason: FrontierReason, count: u64) {
    if count == 0 {
        return;
    }
    if let Some(existing) = frontier
        .iter_mut()
        .find(|f| f.node_id == node_id && f.reason == reason)
    {
        existing.omitted_calls += count;
    } else {
        frontier.push(Frontier {
            reason,
            node_id: node_id.to_string(),
            call_id: None,
            target_id: None,
            next_ordinal: (reason == FrontierReason::Depth).then_some(0),
            omitted_calls: count,
            boundary_reason: None,
        });
    }
}

fn shortest_depths(
    nodes: &mut [GraphNode],
    edges: &[GraphEdge],
    contains: &[Contains],
    direction: GraphDirection,
) {
    let mut depths = BTreeMap::from([(nodes[0].declaration.syntax_id.clone(), 0)]);
    loop {
        let mut changed = false;
        // A boundary is not an included path: only traversed edges set a traversed depth.
        for edge in edges.iter().filter(|edge| edge.visit != Visit::Boundary) {
            if let (Some(from), Some(to)) = (
                depths.get(direction.owner(edge)).copied(),
                direction.neighbor(edge),
            ) && depths.get(to).is_none_or(|depth| *depth > from + 1)
            {
                depths.insert(to.to_owned(), from + 1);
                changed = true;
            }
        }
        // A contains step uses no level (#1855).
        for (from, to) in contains.iter().map(|step| step_ends(step, direction)) {
            if let Some(from) = depths.get(from).copied()
                && depths.get(to).is_none_or(|depth| *depth > from)
            {
                depths.insert(to.to_owned(), from);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // A declaration reached only by dispatch boundaries sits one past its nearest owner.
    let traversed: BTreeSet<String> = depths.keys().cloned().collect();
    for edge in edges.iter().filter(|edge| edge.visit == Visit::Boundary) {
        if let (Some(from), Some(to)) = (
            depths.get(direction.owner(edge)).copied(),
            direction.neighbor(edge),
        ) && !traversed.contains(to)
        {
            let depth = depths.entry(to.to_owned()).or_insert(from + 1);
            *depth = (*depth).min(from + 1);
        }
    }
    for node in nodes {
        node.depth = depths[&node.declaration.syntax_id];
    }
}

#[allow(clippy::too_many_arguments)]
fn finish(
    request: &GraphRequest,
    source: &mut dyn GraphSource,
    scope: Option<&BTreeSet<String>>,
    defaults: Option<&DefaultProducers>,
    nodes: Vec<GraphNode>,
    edges: Vec<GraphEdge>,
    contains: Vec<Contains>,
    mut frontier: Vec<Frontier>,
    filtered_hints: BTreeMap<String, BTreeSet<String>>,
) -> Result<GraphResult> {
    let order: BTreeMap<_, _> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.declaration.syntax_id.as_str(), i))
        .collect();
    let rank = |reason| match reason {
        FrontierReason::Depth => 0,
        FrontierReason::NodeLimit => 1,
        FrontierReason::CallLimit => 2,
        FrontierReason::Filtered => 3,
        FrontierReason::ResponseBytes => 4,
        FrontierReason::Evidence => 5,
        FrontierReason::Closure => 6,
    };
    frontier.sort_by_key(|f| {
        (
            order[f.node_id.as_str()],
            rank(f.reason),
            f.call_id.clone(),
            f.target_id.clone(),
            f.boundary_reason.map(|reason| reason as u8),
        )
    });
    let mut omitted = GraphOmitted {
        filtered: 0,
        call_limit: 0,
        response_bytes: 0,
        depth: 0,
        evidence: (request.direction == GraphDirection::Callers).then_some(0),
    };
    for f in &frontier {
        match f.reason {
            FrontierReason::Depth => omitted.depth += f.omitted_calls,
            FrontierReason::CallLimit => omitted.call_limit += f.omitted_calls,
            FrontierReason::Filtered => omitted.filtered += f.omitted_calls,
            FrontierReason::ResponseBytes => omitted.response_bytes += f.omitted_calls,
            FrontierReason::NodeLimit | FrontierReason::Closure => {}
            FrontierReason::Evidence => *omitted.evidence.get_or_insert(0) += f.omitted_calls,
        }
    }
    let mut hints = BTreeSet::new();
    if omitted.depth > 0 && request.depth < MAX_DEPTH {
        hints.insert("depth".to_string());
    }
    if omitted.call_limit > 0 && request.max_calls < MAX_CALLS {
        hints.insert("maxCalls".to_string());
    }
    if frontier
        .iter()
        .any(|f| f.reason == FrontierReason::NodeLimit)
        && request.max_nodes < MAX_NODES
    {
        hints.insert("maxNodes".to_string());
    }
    for owner_hints in filtered_hints.values() {
        hints.extend(owner_hints.iter().cloned());
    }
    if frontier
        .iter()
        .any(|f| !matches!(f.reason, FrontierReason::Filtered | FrontierReason::Closure))
    {
        hints.insert("rootSyntaxId".to_string());
    }
    let (coverage, all_provenance) = select_evidence(source, scope, &nodes, &edges)?;
    let mut provenance = Vec::new();
    let mut projected_provenance = Vec::new();
    for proof in all_provenance {
        let document = source.document(&proof.document)?;
        if let Some(projection) = &document.projection
            && proof.producer_id != document.native_provenance.producer_id
        {
            let historical = proof.freshness;
            projected_provenance.push(sem::ProjectedEvidence::new(
                proof,
                projection.clone(),
                historical,
            ));
        } else {
            provenance.push(proof);
        }
    }
    let truncated = frontier.iter().any(|f| {
        !matches!(
            f.reason,
            FrontierReason::Filtered | FrontierReason::Evidence | FrontierReason::Closure
        )
    });
    let mut semantic_projections = Vec::new();
    let mut semantic_documents = Vec::new();
    let documents: BTreeSet<_> = nodes
        .iter()
        .map(|node| node.declaration.document.clone())
        .chain(edges.iter().map(|edge| edge.call.document.clone()))
        .collect();
    for key in documents {
        let document = source.document(&key)?;
        if let Some(projection) = &document.projection {
            if !semantic_projections.contains(projection) {
                semantic_projections.push(projection.clone());
            }
            let producer_id = document
                .semantic
                .as_ref()
                .map(|semantic| semantic.coverage.producer_id.clone())
                .or_else(|| request.semantic_producer_id.clone())
                .or_else(|| {
                    defaults
                        .and_then(|defaults| defaults.producer(&key.language))
                        .map(str::to_owned)
                })
                .ok_or_else(|| integrity("projected document has no selected producer"))?;
            semantic_documents.push(crate::model::DocumentSemanticStatus {
                producer_id,
                language: key.language.clone(),
                path: key.path.clone(),
                projection: projection.clone(),
            });
        }
    }
    let partial = !semantic_projections.is_empty()
        || truncated
        || omitted.filtered > 0
        // #1855: nothing says who runs a closure that no named function holds, or whose its
        // calls are.
        || frontier
            .iter()
            .any(|f| f.reason == FrontierReason::Closure)
        // #1687: an evidence cut counts by the sites it cuts. A zero-site cut (a node whose
        // own document lacks usable evidence, with no name-matched caller) leaves none
        // unproven; its frontier row still names the node.
        || omitted.evidence.unwrap_or(0) > 0
        // #1687: an external boundary is a proven site; every other boundary is unproven.
        || edges.iter().any(|edge| {
            edge.visit == Visit::Boundary && edge.boundary_reason != BoundaryReason::External
        });
    let syntax_only = syntax_only(request, defaults, &nodes, &edges);
    let mut warnings = warnings_with(syntax_only, &provenance, &edges);
    if !projected_provenance.is_empty() {
        warnings.push(Warning { code: WarningCode::StaleEvidence,
            message: "Historical semantic basis overlay; effective freshness is not fresh and no current semantic absence is implied.".into(), provenance_id: None });
    }
    Ok(GraphResult {
        request: request.clone(),
        resolved_revision_id: request.revision_id.clone(),
        nodes,
        edges,
        contains,
        frontier,
        coverage,
        provenance,
        projected_provenance,
        partial,
        truncated,
        warnings,
        omitted,
        hints: hints.into_iter().collect(),
        filtered_hints,
        semantic_projections,
        semantic_documents,
        expanded: Vec::new(),
        interrupted: None,
    })
}

/// Coverage and provenance relevant to the returned nodes and calls, deduplicated and sorted.
fn select_evidence(
    source: &mut dyn GraphSource,
    scope: Option<&BTreeSet<String>>,
    nodes: &[GraphNode],
    edges: &[GraphEdge],
) -> Result<(Vec<sem::Coverage>, Vec<sem::Provenance>)> {
    let mut returned: BTreeMap<DocumentKey, BTreeSet<&str>> = BTreeMap::new();
    for node in nodes {
        returned
            .entry((*node.declaration.document).clone())
            .or_default()
            .insert(&node.declaration.syntax_id);
    }
    for edge in edges {
        returned.entry((*edge.call.document).clone()).or_default();
    }
    let mut coverage: BTreeMap<CoverageKey, sem::Coverage> = BTreeMap::new();
    let mut provenance: BTreeMap<String, sem::Provenance> = BTreeMap::new();
    let mut add_coverage = |row: &sem::Coverage| {
        coverage.insert(coverage_key(row), row.clone());
    };
    let mut docs = BTreeMap::new();
    for key in returned.keys() {
        docs.insert(key.clone(), source.document(key)?);
    }
    let mut add_proof = |proof: &sem::Provenance| {
        provenance.insert(proof.id.clone(), proof.clone());
    };
    for doc in docs.values() {
        add_coverage(&doc.native_coverage);
        add_proof(&doc.native_provenance);
        if let Some(semantic) = semantic(scope, doc)? {
            add_coverage(&semantic.coverage);
        }
    }
    for edge in edges {
        let Some(binding) = &edge.binding else {
            continue;
        };
        let semantic = semantic(scope, &docs[&edge.call.document])?
            .ok_or_else(|| integrity("binding returned without producer evidence"))?;
        let proof_of = |id: &str| {
            semantic
                .provenance
                .get(id)
                .ok_or_else(|| integrity("binding provenance missing"))
        };
        add_proof(proof_of(&binding.provenance_id)?);
        if binding.resolution == Resolution::Ambiguous {
            for other in semantic
                .call_bindings
                .iter()
                .filter(|b| b.call_id == binding.call_id && b.resolution == Resolution::Ambiguous)
            {
                if let Some(proof) = semantic.provenance.get(&other.provenance_id) {
                    add_proof(proof);
                }
            }
        }
    }
    for (key, ids) in &returned {
        if !nodes.iter().any(|n| *n.declaration.document == *key) {
            continue;
        }
        let Some(semantic) = semantic(scope, &docs[key])? else {
            continue;
        };
        if matches!(
            semantic.coverage.state,
            CoverageState::Failed | CoverageState::Omitted
        ) {
            for id in ids {
                if let Some(history) = source.history(key, id)? {
                    add_coverage(&history.coverage);
                    for proof in &history.provenance {
                        add_proof(proof);
                    }
                }
            }
        } else if semantic.coverage.selected {
            // #1701: a lean source reads each node's declaration-fact proofs by key; the
            // document then holds none of its facts to scan.
            let mut lean = Vec::new();
            for id in ids {
                if let Some(proofs) = source.declaration_proofs(key, id)? {
                    lean.push(proofs);
                }
            }
            if !lean.is_empty() {
                if lean.len() != ids.len() {
                    return Err(integrity("lean declaration proofs incomplete"));
                }
                for proof in lean.iter().flatten() {
                    add_proof(proof);
                }
                continue;
            }
            let internal_here = |target: &Target| match target {
                Target::Internal {
                    syntax_id,
                    document,
                    ..
                } => document == key && ids.contains(syntax_id.as_str()),
                Target::External { .. } => false,
            };
            let mut named: Vec<&str> = Vec::new();
            named.extend(
                semantic
                    .declaration_bindings
                    .iter()
                    .filter(|b| b.syntax_id.as_deref().is_some_and(|id| ids.contains(id)))
                    .map(|b| b.provenance_id.as_str()),
            );
            named.extend(
                semantic
                    .symbols
                    .iter()
                    .filter(|s| s.declarations.iter().any(internal_here))
                    .map(|s| s.provenance_id.as_str()),
            );
            named.extend(
                semantic
                    .type_relationships
                    .iter()
                    .filter(|r| internal_here(&r.source))
                    .map(|r| r.provenance_id.as_str()),
            );
            for id in named {
                let proof = semantic
                    .provenance
                    .get(id)
                    .ok_or_else(|| integrity("declaration fact provenance missing"))?;
                add_proof(proof);
            }
        }
    }
    Ok((
        coverage.into_values().collect(),
        provenance.into_values().collect(),
    ))
}

/// What a scoped `coverageIncomplete` says a gap could hold, in a Sequence view.
pub const SEQUENCE_GAP: &str = "a call of this view";

/// Engine evidence/warnings for ungrouped measured occurrences in another pinned view, whose
/// `gaps` are the unmeasured source that could hold a call of a body it expanded (#1687).
pub(crate) fn occurrence_warnings(
    request: &GraphRequest,
    source: &mut dyn GraphSource,
    scope: Option<&BTreeSet<String>>,
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    gaps: &SiteGaps,
) -> Result<Vec<Warning>> {
    let (_, provenance) = select_evidence(source, scope, nodes, edges)?;
    let syntax_only = request
        .semantic_producer_id
        .is_none()
        .then(|| UNSELECTED_MESSAGE.to_string());
    Ok(with_gaps(
        warnings_with(syntax_only, &provenance, edges),
        gaps,
        SEQUENCE_GAP,
    ))
}

/// The `syntaxOnly` message of an answer, if any. An explicit producer never warns (D8).
/// Without one, a source with no default selection warns as before. Under the per-language
/// default (#483), each returned language without a producer names its reason.
fn syntax_only(
    request: &GraphRequest,
    defaults: Option<&DefaultProducers>,
    nodes: &[GraphNode],
    edges: &[GraphEdge],
) -> Option<String> {
    if request.semantic_producer_id.is_some() {
        return None;
    }
    let Some(defaults) = defaults else {
        return Some(UNSELECTED_MESSAGE.to_string());
    };
    let languages: BTreeSet<&str> = nodes
        .iter()
        .map(|node| node.declaration.document.language.as_str())
        .chain(
            edges
                .iter()
                .map(|edge| edge.call.document.language.as_str()),
        )
        .collect();
    let mut notes: Vec<String> = Vec::new();
    for note in languages.into_iter().filter_map(|l| defaults.note(l)) {
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    (!notes.is_empty()).then(|| notes.join("; "))
}

/// Exactly the warnings-v1 set of a call graph whose expanded nodes' unmeasured source is
/// `gaps` (#1687), unique by `(code, provenanceId)` and in contract order.
pub fn warnings_v1(
    request: &GraphRequest,
    gaps: &SiteGaps,
    provenance: &[sem::Provenance],
    edges: &[GraphEdge],
) -> Vec<Warning> {
    let syntax_only = request
        .semantic_producer_id
        .is_none()
        .then(|| UNSELECTED_MESSAGE.to_string());
    with_gaps(
        warnings_with(syntax_only, provenance, edges),
        gaps,
        GRAPH_GAP,
    )
}

/// The warnings-v1 set but the scoped `coverageIncomplete`, which [`with_gaps`] adds.
fn warnings_with(
    syntax_only: Option<String>,
    provenance: &[sem::Provenance],
    edges: &[GraphEdge],
) -> Vec<Warning> {
    let mut keys: BTreeMap<(WarningCode, Option<String>), &str> = BTreeMap::new();
    if let Some(message) = syntax_only.as_deref() {
        keys.insert((WarningCode::SyntaxOnly, None), message);
    }
    for proof in provenance {
        match proof.freshness {
            Freshness::Stale => {
                keys.insert(
                    (WarningCode::StaleEvidence, Some(proof.id.clone())),
                    "Returned provenance is stale.",
                );
            }
            Freshness::PossiblyStale => {
                keys.insert(
                    (WarningCode::StaleEvidence, None),
                    "At least one returned provenance is possibly stale.",
                );
            }
            Freshness::Fresh => {}
        }
    }
    for binding in edges.iter().filter_map(|edge| edge.binding.as_ref()) {
        if binding.stale_target == Some(true) {
            keys.insert(
                (
                    WarningCode::StaleTarget,
                    Some(binding.provenance_id.clone()),
                ),
                "A returned binding has a stale target.",
            );
        }
        if binding.resolution == Resolution::Ambiguous {
            keys.insert(
                (
                    WarningCode::BindingAmbiguous,
                    Some(binding.provenance_id.clone()),
                ),
                "A returned binding is ambiguous.",
            );
        }
    }
    keys.into_iter()
        .map(|((code, provenance_id), message)| Warning {
            code,
            message: message.to_string(),
            provenance_id,
        })
        .collect()
}
