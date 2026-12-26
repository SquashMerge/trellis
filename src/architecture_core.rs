//! What Architecture needs from one revision, computed once (#556).
//!
//! References, rules and metrics all start from the same native rows. A core reads them once
//! and keeps only what later reads select from: no source text, syntax trees or semantic rows.
//! `crate::http::architecture` owns building one per head; reads project from it. Only the
//! read itself holds a SQLite transaction, so the longer computing never delays a publication.
use crate::metrics::DeclarationMetrics;
use crate::metrics_read::{
    METRICS_WORKER_CHECK_EVERY, MetricsComputedDocument, MetricsDocumentFailure, MetricsReadCheck,
};
use crate::model::IndexPin;
use crate::native_records::{DeclarationRole, DocumentKey};
use crate::references::{Projection, ReferenceBase};
use crate::rules::{Config, RuleError, RulesBase};
use crate::store::{EvidenceResponse, SelectedIntegrity, Store};
use anyhow::Result;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

mod building;
pub(crate) mod dependencies;
mod diff_check;
mod proposal;

pub use building::ArchitectureBuilding;
pub(crate) use building::{CoreRules, RETRY_AFTER_MS, WantedRules};

pub(crate) use proposal::{
    ProposalInputs, ProposedCore, check_supported, inert, proposal_value, propose,
};

#[cfg(feature = "test-support")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ArchitectureExecutionBranch {
    Candidate,
    Retry,
    Oracle,
}

#[cfg(feature = "test-support")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchitectureExecutionEvent {
    ReferenceInvocation,
    MetricWorker,
    BeforeMetricCommit,
    MetricCommit,
}

#[cfg(feature = "test-support")]
#[derive(Clone, Debug, Default)]
pub struct ArchitectureExecutionTrace {
    pub file_references: Vec<DocumentKey>,
    pub measured_sources: Vec<DocumentKey>,
    /// Present once reference computation completed, independently of later metrics.
    pub references: Option<crate::references::ReferenceReplayTrace>,
}

#[cfg(feature = "test-support")]
pub type ArchitectureExecutionHook = Arc<
    dyn Fn(ArchitectureExecutionBranch, ArchitectureExecutionEvent, &DocumentKey) -> Result<()>
        + Send
        + Sync,
>;

#[cfg(feature = "test-support")]
pub(crate) struct ArchitectureExecutionObserver {
    branch: ArchitectureExecutionBranch,
    hook: Option<ArchitectureExecutionHook>,
    trace: Mutex<ArchitectureExecutionTrace>,
}

#[cfg(feature = "test-support")]
thread_local! {
    // Reference admission and metric commits run on the computing thread. Full metric
    // workers receive an explicit observer clone only for the worker admission seam.
    static EXECUTION_OBSERVER: std::cell::RefCell<Option<Arc<ArchitectureExecutionObserver>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(feature = "test-support")]
pub(crate) struct ArchitectureExecutionScope {
    previous: Option<Arc<ArchitectureExecutionObserver>>,
    thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(feature = "test-support")]
impl Drop for ArchitectureExecutionScope {
    fn drop(&mut self) {
        EXECUTION_OBSERVER.with(|observer| {
            *observer.borrow_mut() = self.previous.take();
        });
    }
}

#[cfg(feature = "test-support")]
impl ArchitectureExecutionObserver {
    pub(crate) fn new(
        branch: ArchitectureExecutionBranch,
        hook: Option<ArchitectureExecutionHook>,
    ) -> Arc<Self> {
        Arc::new(Self {
            branch,
            hook,
            trace: Mutex::default(),
        })
    }

    pub(crate) fn enter(self: &Arc<Self>) -> ArchitectureExecutionScope {
        ArchitectureExecutionScope {
            previous: EXECUTION_OBSERVER.with(|observer| observer.replace(Some(self.clone()))),
            thread: std::marker::PhantomData,
        }
    }

    fn current() -> Option<Arc<Self>> {
        EXECUTION_OBSERVER.with(|observer| observer.borrow().clone())
    }

    pub(crate) fn snapshot(&self) -> ArchitectureExecutionTrace {
        self.trace.lock().unwrap().clone()
    }

    fn event(&self, event: ArchitectureExecutionEvent, key: &DocumentKey) -> Result<()> {
        {
            let mut trace = self.trace.lock().unwrap();
            match event {
                ArchitectureExecutionEvent::ReferenceInvocation => {
                    trace.file_references.push(key.clone())
                }
                ArchitectureExecutionEvent::MetricCommit => {
                    trace.measured_sources.push(key.clone())
                }
                ArchitectureExecutionEvent::MetricWorker
                | ArchitectureExecutionEvent::BeforeMetricCommit => {}
            }
        }
        // Never run a barrier or test callback while holding the observation lock.
        self.hook
            .as_ref()
            .map_or(Ok(()), |hook| hook(self.branch, event, key))
    }
}

#[cfg(feature = "test-support")]
pub(crate) fn architecture_execution_event(
    event: ArchitectureExecutionEvent,
    key: &DocumentKey,
) -> Result<()> {
    ArchitectureExecutionObserver::current().map_or(Ok(()), |observer| observer.event(event, key))
}

#[cfg(feature = "test-support")]
pub(crate) fn architecture_references_completed(trace: crate::references::ReferenceReplayTrace) {
    if let Some(observer) = ArchitectureExecutionObserver::current() {
        observer.trace.lock().unwrap().references = Some(trace);
    }
}

/// The checked arguments of one architecture operation.
#[derive(Clone)]
pub(crate) struct ArchitectureArguments {
    pub(crate) pin: Option<IndexPin>,
    /// A rules diff only (#1373): the earlier revision it compares the pinned one with.
    pub(crate) base: Option<IndexPin>,
    pub(crate) paths: Vec<String>,
    /// References only (#837): the normalized directory every source lies under.
    pub(crate) prefix: Option<String>,
    /// References only (#837): `groupBy:"package"`, which needs each file's app.
    pub(crate) apps: bool,
    /// #851: the `app` filter of references, check and endpoints, an app name or manifest path.
    pub(crate) app: Option<String>,
    /// Endpoints only (#851): the method and exact path template a read keeps.
    pub(crate) method: Option<String>,
    pub(crate) path_template: Option<String>,
    pub(crate) sample_limit: usize,
    /// References only (#1688): add the answer's `completeness`. Only an MCP read asks for
    /// it, through [`COMPLETENESS_ARGUMENT`]; the CLI keeps its own contract.
    pub(crate) completeness: bool,
}

/// #1688: the internal argument that asks a references read for the answer's
/// `completeness`. No client can pass it.
pub(crate) const COMPLETENESS_ARGUMENT: &str = "_answerCompleteness";

impl ArchitectureArguments {
    pub(crate) fn pin(&self) -> Option<IndexPin> {
        self.pin
    }
    /// App groups (#837), an `app` filter, or endpoints (#851): each file's app, which
    /// evaluates the rules when there are any.
    pub(crate) fn apps(&self) -> bool {
        self.apps || self.app.is_some()
    }
    pub(crate) fn scoped(&self) -> bool {
        !self.paths.is_empty() || self.prefix.is_some()
    }
}

/// How far one core build has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ArchitectureProgress {
    pub phase: &'static str,
    pub completed: usize,
    pub total: usize,
}

/// A summary with nothing to compute, or the head of one that needs a core.
pub(crate) enum ArchitectureView {
    Done(serde_json::Value),
    Ready {
        pin: IndexPin,
        payload: serde_json::Value,
    },
}

/// One document's metrics rows for every role.
pub(crate) struct MetricsDocument {
    pub(crate) rows: Vec<DeclarationMetrics>,
    pub(crate) gap: Option<crate::syntax_bounds::SyntaxGap>,
    pub(crate) physical_lines: usize,
    pub(crate) physical_bytes: usize,
    pub(crate) file_role: DeclarationRole,
}
/// Each document's rows are shared, so a later result can keep a document that did not
/// change (#1301).
pub(crate) type ArchitectureMetrics = BTreeMap<DocumentKey, Arc<MetricsDocument>>;

/// A kept build failure that is neither the rules file's nor the stored evidence's, such as a
/// work bound. It says nothing about what a read finds without the core (#1939).
#[derive(Debug)]
pub(crate) struct BuildFailed(String);
impl std::fmt::Display for BuildFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for BuildFailed {}

/// A failure this revision and rules file will repeat: kept and answered like a result, so
/// that a read fails as a computed read did. Contention and cancellation are never kept.
#[derive(Clone, Debug)]
pub(crate) struct CoreFailure {
    rule: Option<RuleError>,
    integrity: bool,
    message: String,
}
impl CoreFailure {
    pub(crate) fn of(error: &anyhow::Error) -> Self {
        Self {
            rule: error.downcast_ref::<RuleError>().cloned(),
            integrity: error
                .chain()
                .any(|cause| cause.downcast_ref::<SelectedIntegrity>().is_some()),
            message: format!("{error:#}"),
        }
    }
    pub(crate) fn error(&self) -> anyhow::Error {
        match &self.rule {
            Some(rule) => rule.clone().into(),
            None if self.integrity => SelectedIntegrity(self.message.clone()).into(),
            None => BuildFailed(self.message.clone()).into(),
        }
    }
    /// A build that panicked has no error to keep.
    pub(crate) fn panicked() -> Self {
        Self {
            rule: None,
            integrity: false,
            message: "store_unavailable: architecture build failed".into(),
        }
    }
    /// Whether computing this revision and rules file again would fail the same way.
    pub(crate) fn repeats(error: &anyhow::Error) -> bool {
        let message = error.to_string();
        error.downcast_ref::<RuleError>().is_some()
            || message.starts_with("bounded_work")
            || message.starts_with("invalid_source_syntax")
            || error
                .chain()
                .any(|cause| cause.downcast_ref::<SelectedIntegrity>().is_some())
    }
}

struct RulesPart {
    content_hash: String,
    base: Result<RulesBase, CoreFailure>,
}

type SummaryKey = (String, String, bool);

/// A shared finished summary. Edges carry no per-file pairs: the edge scope of
/// `architecture/details` pages them (#917).
pub(crate) struct ArchitectureSummary(pub(crate) Arc<serde_json::Value>);
impl serde::Serialize for ArchitectureSummary {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

/// One revision's references, its rules at one file hash, and its metrics.
pub(crate) struct ArchitectureCore {
    pub(crate) pin: IndexPin,
    references: ReferenceBase,
    rules: Option<RulesPart>,
    /// `None` when this core was computed for one read that has no use for metrics.
    metrics: Option<Result<ArchitectureMetrics, CoreFailure>>,
    /// Every build manifest's app-detection outcome, before any rules file hides some.
    app_candidates: Result<crate::apps::Candidates, CoreFailure>,
    /// Server routes and client calls, computed only when detected plus authored apps number
    /// two or more, or the rules file has a resource rule ([`interfaces_extracted`]), with or
    /// without a rules file (#851, #1273).
    interfaces: Option<Result<crate::interfaces::Extraction, CoreFailure>>,
    /// Finished summaries; one per valid role, aggregate and workbench choice.
    summaries: Mutex<BTreeMap<SummaryKey, Arc<serde_json::Value>>>,
    dependencies: dependencies::ArchitectureDependencies,
    /// The import specifier mappings its references resolved through (#1131).
    specifiers: Vec<crate::architecture_inputs::SpecifierMapping>,
    /// Each document's producer evidence standing, which a rules diff compares (#1373).
    semantic_standing: Arc<BTreeMap<crate::rules::DocumentPath, crate::rules::SemanticStanding>>,
    /// The whole checkout's app assignment under this core's rules file (#1562), once
    /// computed. The owner computes it before it publishes the core, so a read never
    /// repeats the whole checkout's projection and evaluation inside its deadline.
    app_part: KeptAppPart,
    /// A rules diff's evaluation of this core, once one ran (#1536).
    diff_check: diff_check::KeptDiffCheck,
}

#[derive(Default)]
struct KeptAppPart {
    outcome: std::sync::OnceLock<std::result::Result<Arc<AppPart>, CoreFailure>>,
    /// How often the whole checkout was projected from this core, by any reader.
    #[cfg(feature = "test-support")]
    whole_projections: std::sync::atomic::AtomicUsize,
}

/// Each file's app from the whole checkout's evaluation (#851), kept with the core (#1562).
pub(crate) struct AppPart {
    /// The effective app inventory, in inventory order.
    pub(crate) apps: Vec<crate::apps::App>,
    /// Each native module's layer, as the evaluation assigned it; empty without a rules file.
    pub(crate) layers: BTreeMap<String, Option<String>>,
    /// Every native module's path and language, in the projection's order.
    pub(crate) modules: Vec<(String, String)>,
}

impl ArchitectureCore {
    /// The kept app assignment, when `config` is the rules file this core was built for.
    pub(crate) fn app_part(&self, config: Option<&Config>) -> Option<Result<Arc<AppPart>>> {
        self.keeps_app_part(config)
            .then(|| self.app_part.outcome.get())
            .flatten()
            .map(|part| part.clone().map_err(|failure| failure.error()))
    }
    /// Keep `part` as this core's app assignment. A core of another rules file keeps none,
    /// and the first kept outcome stays.
    pub(crate) fn remember_app_part(
        &self,
        config: Option<&Config>,
        part: std::result::Result<Arc<AppPart>, CoreFailure>,
    ) {
        if self.keeps_app_part(config) {
            let _ = self.app_part.outcome.set(part);
        }
    }
    fn keeps_app_part(&self, config: Option<&Config>) -> bool {
        self.rules_hash() == config.map(|config| config.content_hash.as_str())
    }
    pub(crate) fn incremental_base_eligible(&self) -> bool {
        self.metrics_if_computed().is_some()
            && self.dependencies.order.len() == self.dependencies.documents.len()
    }

    pub(crate) fn document_keys(&self) -> &[DocumentKey] {
        &self.dependencies.order
    }

    /// Every Rust document's proved crate root (#1274), for Rust module paths (#1671).
    pub(crate) fn rust_crates(&self) -> &crate::references::RustCrates {
        self.references.rust_crates()
    }

    /// What the derived keys of a Rust module path name through `pub use` re-exports
    /// (#1712), as the reference resolution proved them.
    pub(crate) fn rust_reexports(
        &self,
        keys: &BTreeMap<String, std::collections::BTreeSet<String>>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<crate::references::RustReexports> {
        self.references.rust_reexports(keys, check)
    }

    /// One hop of Rust glob re-exports from the derived keys of a module path (#1717).
    pub(crate) fn rust_glob_step(
        &self,
        keys: &BTreeMap<String, std::collections::BTreeSet<String>>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<crate::references::RustGlobStep> {
        self.references.rust_glob_step(keys, check)
    }

    pub(crate) fn full_reference_trace(
        &self,
        limit: usize,
    ) -> crate::references::ReferenceReplayTrace {
        self.references
            .full_trace(limit, crate::parallel::default_workers())
    }

    pub(crate) fn references(
        &self,
        paths: &[String],
        test_features: &[String],
        sample_limit: usize,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Projection> {
        #[cfg(feature = "test-support")]
        if paths.is_empty() {
            self.app_part
                .whole_projections
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        self.references.select_classified(
            paths,
            None,
            None,
            test_features,
            sample_limit,
            self.site_rules(),
            check,
        )
    }
    /// What the rules part judges per site, when it has a usable base: the classes of calls
    /// for `within` access rules (#1266) and the paths access rules select (#1270). A
    /// projection for rules evaluation judges every site with it.
    fn site_rules(&self) -> crate::references::SiteRules<'_> {
        self.rules
            .as_ref()
            .and_then(|part| part.base.as_ref().ok())
            .map(RulesBase::site_rules)
            .unwrap_or_default()
    }
    /// The references of one read's sources: its `paths` under its `prefix` (#837), and in
    /// `files` when given (#851).
    pub(crate) fn references_in(
        &self,
        parsed: &ArchitectureArguments,
        files: Option<&std::collections::BTreeSet<String>>,
        test_features: &[String],
        group_path: Option<&str>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Projection> {
        self.references.select_classified(
            &parsed.paths,
            parsed.prefix.as_deref(),
            files,
            test_features,
            parsed.sample_limit,
            crate::references::SiteRules {
                group_path,
                ..self.site_rules()
            },
            check,
        )
    }
    pub(crate) fn incoming_references(
        &self,
        sources: &std::collections::BTreeSet<String>,
        destinations: &std::collections::BTreeSet<String>,
        test_features: &[String],
        sample_limit: usize,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Projection> {
        self.references
            .select_incoming(sources, destinations, test_features, sample_limit, check)
    }

    pub(crate) fn references_for_files(
        &self,
        sources: &std::collections::BTreeSet<String>,
        test_features: &[String],
        sample_limit: usize,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Projection> {
        self.references.select_files(
            sources,
            test_features,
            sample_limit,
            self.site_rules(),
            check,
        )
    }

    pub(crate) fn display_references(
        &self,
        response: &EvidenceResponse,
        selection: &crate::references::DisplaySelection<'_>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Projection> {
        let keep = selection.source_filter(check)?;
        let rows = response.architecture_producer_references(
            self.pin,
            selection.reference_paths(),
            keep,
            check,
        )?;
        let mut projection = self.references.select_display(
            selection,
            rows,
            |key| response.architecture_reference_document(self.pin, key),
            check,
        )?;
        // #1688: the answer's own completeness, from its partitioned sites and the uncovered
        // source of the documents it searched, at this core's pin.
        if selection.completeness {
            let mut check = || check();
            let gaps = response.architecture_reference_gaps(
                self.pin,
                &projection.scope.documents,
                &mut check,
            )?;
            projection.data["completeness"] = projection.scope.value(&gaps);
        }
        Ok(projection)
    }

    /// The rules part for exactly this file.
    pub(crate) fn rules(&self, config: &Config) -> Result<&RulesBase> {
        match &self.rules {
            Some(part) if part.content_hash == config.content_hash => {
                part.base.as_ref().map_err(CoreFailure::error)
            }
            _ => anyhow::bail!("store_unavailable: architecture rules part"),
        }
    }
    /// Set the rules evaluation's work allowance, for a budget-boundary test.
    #[cfg(test)]
    pub(crate) fn set_rules_limit_for_tests(&mut self, limit: usize) {
        if let Some(RulesPart { base: Ok(base), .. }) = &mut self.rules {
            base.set_limit_for_tests(limit);
        }
    }
    pub(crate) fn metrics(&self) -> Result<&ArchitectureMetrics> {
        match &self.metrics {
            Some(metrics) => metrics.as_ref().map_err(CoreFailure::error),
            None => anyhow::bail!("store_unavailable: architecture metrics part"),
        }
    }
    pub(crate) fn app_candidates(&self) -> Result<&crate::apps::Candidates> {
        self.app_candidates.as_ref().map_err(CoreFailure::error)
    }
    pub(crate) fn interfaces(&self) -> Result<&crate::interfaces::Extraction> {
        match &self.interfaces {
            Some(interfaces) => interfaces.as_ref().map_err(CoreFailure::error),
            None => anyhow::bail!("store_unavailable: architecture interfaces part"),
        }
    }
    /// What rules evaluation reads of the interfaces (#1273): the extraction when `config`
    /// has a resource rule, which this core extracted with its test calls, and `None`
    /// otherwise, so a file without one never depends on the interfaces part.
    pub(crate) fn rules_interfaces(
        &self,
        config: &Config,
    ) -> Result<Option<&crate::interfaces::Extraction>> {
        if config.has_resource_rules() {
            self.interfaces().map(Some)
        } else {
            Ok(None)
        }
    }
    /// Metrics rows for a read that can compute its own if this core failed them.
    pub(crate) fn metrics_if_computed(&self) -> Option<&ArchitectureMetrics> {
        self.metrics.as_ref()?.as_ref().ok()
    }
    /// The import specifier mappings this core's references resolved through (#1131).
    pub(crate) fn specifiers(&self) -> &[crate::architecture_inputs::SpecifierMapping] {
        &self.specifiers
    }
    /// The rules file hash this core evaluated.
    /// Each document's producer evidence standing at this revision (#1373).
    pub(crate) fn semantic_standing(
        &self,
    ) -> &BTreeMap<crate::rules::DocumentPath, crate::rules::SemanticStanding> {
        &self.semantic_standing
    }
    pub(crate) fn rules_hash(&self) -> Option<&str> {
        self.rules.as_ref().map(|part| part.content_hash.as_str())
    }
    /// #1376 part 2: each of `documents` stands no higher than `projected` in a proposal's
    /// core, because it lost a semantic binding into a changed document.
    pub(crate) fn cap_semantic_standing(
        &mut self,
        documents: &std::collections::BTreeSet<crate::rules::DocumentPath>,
    ) {
        use crate::rules::SemanticStanding;
        if documents.is_empty() {
            return;
        }
        let standing = Arc::make_mut(&mut self.semantic_standing);
        for document in documents {
            if let Some(standing) = standing.get_mut(document) {
                *standing = (*standing).min(SemanticStanding::Projected);
            }
        }
    }
    pub(crate) fn summary(&self, key: &SummaryKey) -> Option<Arc<serde_json::Value>> {
        self.summaries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }
    pub(crate) fn remember_summary(
        &self,
        key: SummaryKey,
        summary: serde_json::Value,
    ) -> Arc<serde_json::Value> {
        let summary = Arc::new(summary);
        self.summaries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, summary.clone());
        summary
    }
}

/// One revision's documents, read once in one admitted transaction.
pub(crate) struct ArchitectureInput {
    snapshot: crate::references::Snapshot,
    regions: Vec<Vec<crate::native_records::ControlRegion>>,
    fingerprints: crate::architecture_inputs::ArchitectureFingerprints,
    semantic_counts: crate::store::semantic_display::ArchitectureSemanticCounts,
    /// Each document's Read A table, in snapshot order (#1315).
    tables: Vec<crate::store::NativeTable>,
    /// Where this input's native documents go when it is dropped, whatever the build's
    /// outcome, so the owner's next Read A need not read them again (#1315).
    kept: Option<KeptSlot>,
}

/// What the owner keeps between builds (#1315). Only the owner's builds take and return it.
pub(crate) type KeptSlot = Arc<Mutex<Kept>>;

/// Owner-level auxiliary state (#1315): inputs a later build reads instead of computing
/// them again. No result depends on it.
#[derive(Default)]
pub(crate) struct Kept {
    /// The native documents of the last Read A.
    pub(crate) native: Option<crate::store::KeptNative>,
    /// The syntax-bounds gaps and the Rust catalog's per-file half of the last build that
    /// resolved references.
    pub(crate) syntax: Option<Arc<crate::references::KeptSyntax>>,
    /// The interface extractors' parts of the last build that extracted interfaces.
    pub(crate) interfaces: Option<Arc<crate::interfaces::KeptInterfaces>>,
    /// Keep the native documents packed (#1430, `[daemon] compress_kept_documents`).
    pub(crate) packed: bool,
}

impl Drop for ArchitectureInput {
    fn drop(&mut self) {
        let Some(slot) = self.kept.take() else {
            return;
        };
        let packed = slot.lock().unwrap_or_else(|e| e.into_inner()).packed;
        let kept = crate::store::KeptNative::of(
            self.snapshot.pin.index_generation,
            std::mem::take(&mut self.snapshot.documents),
            std::mem::take(&mut self.regions),
            std::mem::take(&mut self.tables),
            packed,
        );
        slot.lock().unwrap_or_else(|e| e.into_inner()).native = kept;
    }
}

impl ArchitectureInput {
    /// Each snapshot document's stored version, when the owner keeps this build's syntax.
    fn kept_versions(&self) -> Option<Vec<String>> {
        self.kept.as_ref()?;
        (self.tables.len() == self.snapshot.documents.len()).then(|| {
            self.tables
                .iter()
                .map(|table| table.identity.version_id.clone())
                .collect()
        })
    }

    fn keep_syntax(&self, syntax: Option<crate::references::KeptSyntax>) {
        if let (Some(slot), Some(syntax)) = (&self.kept, syntax) {
            slot.lock().unwrap_or_else(|e| e.into_inner()).syntax = Some(Arc::new(syntax));
        }
    }

    /// The documents Read A read rather than took from kept documents.
    pub(crate) fn read_documents(&self) -> Vec<DocumentKey> {
        self.snapshot
            .documents
            .iter()
            .zip(&self.tables)
            .filter(|(_, table)| table.read)
            .map(|(doc, _)| doc.key.clone())
            .collect()
    }

    pub(crate) fn document_keys(&self) -> Vec<DocumentKey> {
        self.fingerprints.documents.keys().cloned().collect()
    }

    pub(crate) fn reference_limit(&self, check: &mut impl FnMut() -> Result<()>) -> Result<usize> {
        Ok(crate::references::work::reference_limit(
            self.snapshot.documents.len(),
            crate::references::work::snapshot_bytes(&self.snapshot, check)?,
        ))
    }
}

struct CoreCompletion<'a> {
    store: &'a Store,
    config: Option<&'a Config>,
    measure: bool,
    progress: &'a (dyn Fn(ArchitectureProgress) + Sync),
}

impl EvidenceResponse {
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn architecture_snapshot_for_tests(
        &self,
        pin: IndexPin,
    ) -> Result<crate::references::Snapshot> {
        let (mut snapshot, _, _) =
            self.architecture_read_a_fingerprinted(Some(pin), &mut || Ok(()), &|_, _| {})?;
        self.architecture_semantic_rows(&mut snapshot, &mut || Ok(()))?;
        Ok(snapshot)
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn architecture_full_for_tests(&self, pin: IndexPin) -> Result<serde_json::Value> {
        let config = self.rules_bundle_at(Some(pin))?;
        self.architecture_core_at(pin, config.as_ref(), true, &mut || Ok(()), &|_| {})?
            .canonical()
    }

    /// Expected structural provenance from this same-pin admitted native Read A.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn architecture_manifests_for_tests(
        &self,
        pin: IndexPin,
    ) -> Result<Vec<crate::architecture_inputs::ManifestInput>> {
        let (snapshot, _, _) =
            self.architecture_read_a_fingerprinted(Some(pin), &mut || Ok(()), &|_, _| {})?;
        Ok(snapshot.manifests)
    }

    /// The documents a core computes from: read A, then read B, in this one transaction.
    pub(crate) fn architecture_input(
        &self,
        pin: IndexPin,
        check: &mut (impl FnMut() -> Result<()> + Send),
        progress: &(dyn Fn(ArchitectureProgress) + Sync),
    ) -> Result<ArchitectureInput> {
        let mut input = self.architecture_native_input(pin, check, progress)?;
        self.architecture_semantic_input(&mut input, check)?;
        Ok(input)
    }

    /// Read A (#1301): every document's native rows, the retained manifests and the root
    /// TypeScript config, reported as `reading`. The documents have no semantic rows yet.
    pub(crate) fn architecture_native_input(
        &self,
        pin: IndexPin,
        check: &mut (impl FnMut() -> Result<()> + Send),
        progress: &(dyn Fn(ArchitectureProgress) + Sync),
    ) -> Result<ArchitectureInput> {
        self.architecture_native_input_kept(pin, None, check, progress)
    }

    /// Read A with the owner's kept native documents (#1315): those whose stored identity
    /// is unchanged are taken rather than read, and the input returns its documents to
    /// `kept` when it is dropped. Without `kept` every document is read.
    pub(crate) fn architecture_native_input_kept(
        &self,
        pin: IndexPin,
        kept: Option<&KeptSlot>,
        check: &mut (impl FnMut() -> Result<()> + Send),
        progress: &(dyn Fn(ArchitectureProgress) + Sync),
    ) -> Result<ArchitectureInput> {
        let mut held = kept.map(|slot| slot.lock().unwrap_or_else(|e| e.into_inner()));
        let (snapshot, regions, fingerprints, tables) = self
            .architecture_read_a_kept(
                Some(pin),
                held.as_mut().and_then(|held| held.native.as_mut()),
                check,
                &|completed, total| {
                    progress(ArchitectureProgress {
                        phase: "reading",
                        completed,
                        total,
                    });
                },
            )
            .map_err(|error| self.store.report_index_failure(error))?;
        drop(held);
        Ok(ArchitectureInput {
            snapshot,
            regions,
            fingerprints,
            semantic_counts: Default::default(),
            tables,
            kept: kept.cloned(),
        })
    }

    /// Read B (#1301): the semantic rows of every document of `input`, at its pin. This
    /// response may be a later admitted transaction than read A's; it reads the same rows.
    pub(crate) fn architecture_semantic_input(
        &self,
        input: &mut ArchitectureInput,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<()> {
        input.semantic_counts = self
            .architecture_semantic_for_sources(
                &mut input.snapshot,
                crate::store::semantic_display::ArchitectureSemanticSources::All,
                check,
            )
            .map_err(|error| self.store.report_index_failure(error))?;
        Ok(())
    }

    /// Read and compute one revision's core for this one read.
    pub(crate) fn architecture_core_at(
        &self,
        pin: IndexPin,
        config: Option<&Config>,
        measure: bool,
        check: &mut (impl FnMut() -> Result<()> + Send),
        progress: &(dyn Fn(ArchitectureProgress) + Sync),
    ) -> Result<ArchitectureCore> {
        let mut input = self.architecture_input(pin, check, progress)?;
        // A read without the rules still resolves through the file's specifiers (#1131).
        input.snapshot.specifiers = self.specifiers(config);
        ArchitectureCore::compute(&self.store, input, config, measure, check, progress)
    }

    /// The revision this read answers.
    pub(crate) fn selected_pin(&self, pin: Option<IndexPin>) -> Result<IndexPin> {
        Ok(self.selected(pin)?.pin)
    }
}

impl ArchitectureCore {
    /// Compute a core from documents already read; this touches no SQLite. A rules or metrics
    /// failure of the revision stays in its part, so references remain readable. `check`
    /// failures propagate.
    pub(crate) fn compute(
        store: &Store,
        mut input: ArchitectureInput,
        config: Option<&Config>,
        measure: bool,
        check: &mut (impl FnMut() -> Result<()> + Send),
        progress: &(dyn Fn(ArchitectureProgress) + Sync),
    ) -> Result<Self> {
        if let Some(config) = config {
            input.snapshot.specifiers = config.specifiers().to_vec();
        }
        progress(ArchitectureProgress {
            phase: "resolving",
            completed: 0,
            total: input.snapshot.documents.len(),
        });
        let versions = input.kept_versions();
        let (references, syntax) =
            crate::references::resolve_all_keeping(&input.snapshot, versions.as_deref(), check)?;
        input.keep_syntax(syntax);
        #[cfg(feature = "test-support")]
        if ArchitectureExecutionObserver::current().is_some() {
            let limit = input.reference_limit(&mut || Ok(()))?;
            architecture_references_completed(
                references.full_trace(limit, crate::parallel::default_workers()),
            );
        }
        Self::complete(
            input,
            references,
            CoreCompletion {
                store,
                config,
                measure,
                progress,
            },
            None,
            check,
        )
    }

    /// Rules, apps and interfaces always see the complete current snapshot. Only the
    /// reference engine and metric selection differ between the two compute paths.
    fn complete(
        input: ArchitectureInput,
        references: ReferenceBase,
        context: CoreCompletion<'_>,
        reuse: Option<(&ArchitectureCore, &std::collections::BTreeSet<DocumentKey>)>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Self> {
        let CoreCompletion {
            store,
            config,
            measure,
            progress,
        } = context;
        let mut input = input;
        let fingerprints = std::mem::take(&mut input.fingerprints);
        // The kept documents are returned at this native revision.
        input
            .fingerprints
            .native_revision
            .clone_from(&fingerprints.native_revision);
        let semantic_counts = std::mem::take(&mut input.semantic_counts);
        let snapshot = &input.snapshot;
        let regions = &input.regions;
        let total = snapshot.documents.len();
        let report = |phase| {
            progress(ArchitectureProgress {
                phase,
                completed: 0,
                total,
            });
        };
        let semantic_standing = Arc::new(
            fingerprints
                .semantic_states
                .iter()
                .map(|(key, state)| {
                    (
                        (key.language.clone(), key.path.clone()),
                        semantic_standing(state),
                    )
                })
                .collect(),
        );
        let mut dependencies = dependencies::ArchitectureDependencies::full(
            snapshot,
            fingerprints,
            &semantic_counts.sources,
            semantic_counts.global,
            &references,
        )?;
        if let Some((base, _)) = reuse {
            dependencies.share_unchanged(&base.dependencies);
        }
        report("evaluating");
        let rules = config
            .map(|config| {
                let base = match crate::rules::prepare(config, snapshot, check) {
                    Ok(base) => Ok(base),
                    Err(error) if CoreFailure::repeats(&error) => Err(CoreFailure::of(&error)),
                    Err(error) => return Err(error),
                };
                Ok(RulesPart {
                    content_hash: config.content_hash.clone(),
                    base,
                })
            })
            .transpose()?;
        let metrics = if measure {
            report("measuring");
            let measured = match reuse {
                Some((base, changed)) => engine::measure_changed_documents(
                    store,
                    snapshot,
                    regions,
                    base.metrics()?,
                    changed,
                    check,
                    progress,
                ),
                None => measure_documents(store, snapshot, regions, check, progress),
            };
            Some(match measured {
                Ok(metrics) => Ok(metrics),
                Err(error) if CoreFailure::repeats(&error) => Err(CoreFailure::of(&error)),
                Err(error) => return Err(error),
            })
        } else {
            None
        };
        let app_candidates = kept(crate::rules::app_candidates(snapshot, check))?;
        let interfaces = match (config, &app_candidates) {
            // Authored apps can split one manifest's checkout (#794), so they count too: an
            // upper bound of the effective inventory. Without a rules file every detected
            // manifest is an app (#851: endpoint reads take them too).
            (config, Ok(candidates)) if interfaces_extracted(config, candidates) => {
                let mut work =
                    crate::references::work::Work::new(crate::references::work::rules_limit(
                        snapshot.documents.len(),
                        crate::references::work::snapshot_bytes(snapshot, check)?,
                    ));
                // App-scoped wrappers (#855) need each file's app, as rule evaluation assigns
                // it; a failed rules part is this part's failure too. Without a rules file
                // there are no configured wrappers.
                let wrappers = config.map_or(&[][..], |config| config.interface_wrappers());
                let apps = match config {
                    Some(config) if wrappers.iter().any(|wrapper| wrapper.app.is_some()) => {
                        match rules.as_ref().map(|part| &part.base) {
                            Some(Ok(base)) => kept(crate::rules::file_apps(
                                config,
                                base,
                                snapshot
                                    .documents
                                    .iter()
                                    .filter(|doc| {
                                        matches!(
                                            doc.key.language.as_str(),
                                            "javascript" | "typescript"
                                        )
                                    })
                                    .map(|doc| doc.key.path.as_str()),
                                &mut work,
                                check,
                            ))?,
                            Some(Err(failure)) => Err(failure.clone()),
                            None => Ok(Default::default()),
                        }
                    }
                    _ => Ok(Default::default()),
                };
                Some(match apps {
                    Ok(apps) => {
                        // Only an incremental build reuses kept extractor parts: a kept part
                        // that does not fit its budget is then retried in full (#1315).
                        let parts = reuse.and(input.kept.as_ref()).and_then(|slot| {
                            slot.lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .interfaces
                                .clone()
                        });
                        let versions = input.kept_versions();
                        kept(
                            crate::interfaces::extract_keeping(
                                snapshot,
                                wrappers,
                                &apps,
                                references.rust_crates(),
                                &mut work,
                                parts.as_deref(),
                                versions.as_deref(),
                                config.is_some_and(Config::has_resource_rules),
                                check,
                            )
                            .map(|(extraction, parts)| {
                                if let (Some(slot), Some(parts)) = (&input.kept, parts) {
                                    slot.lock().unwrap_or_else(|e| e.into_inner()).interfaces =
                                        Some(Arc::new(parts));
                                }
                                extraction
                            }),
                        )?
                    }
                    Err(failure) => Err(failure),
                })
            }
            (_, Ok(_)) => Some(Ok(crate::interfaces::Extraction::default())),
            // Failed app detection is the part's failure too, never an empty extraction.
            (_, Err(failure)) => Some(Err(failure.clone())),
        };
        check()?;
        Ok(Self {
            pin: snapshot.pin,
            references,
            rules,
            metrics,
            app_candidates,
            interfaces,
            summaries: Mutex::default(),
            dependencies,
            specifiers: snapshot.specifiers.clone(),
            semantic_standing,
            app_part: KeptAppPart::default(),
            diff_check: Default::default(),
        })
    }
}

/// The path a supplied-base plan takes. The runtime owner selects bases separately.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchitectureBuildPath {
    Full(FullReason),
    Incremental {
        dirty: Vec<DocumentKey>,
        patched: Vec<DocumentKey>,
        reused: Vec<DocumentKey>,
    },
}

/// Why a build read and computed every document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullReason {
    /// The build had no earlier result to start from.
    NoBase,
    DocumentSetChanged,
    ManifestsChanged,
    /// The root tsconfig, or the rules file's import specifier mappings (#1131), changed.
    RootTsconfigChanged,
    ProducerSetChanged,
    RawSelectionsChanged,
    DirtyMajority,
    RustCatalogChanged,
    PythonCatalogChanged,
    JavascriptCatalogChanged,
    JavaCatalogChanged,
    ReferenceWorkMargin,
    /// An ordinary incremental failure was retried through the independent full path.
    IncrementalFailure,
}

#[cfg(all(test, feature = "test-support"))]
pub(crate) use engine::prepare_architecture;
#[cfg(feature = "test-support")]
pub use engine::{
    ArchitectureBuildForTests, ArchitectureCoreHandle, ArchitectureCoreWeak, ArchitectureSharing,
};
pub(crate) use engine::{
    ArchitectureBuildPlan, ArchitectureReadA, ArchitectureReadB, ReferenceWorkMargin,
    finish_architecture, prepare_architecture_from,
};

#[cfg(feature = "test-support")]
impl ArchitectureCore {
    pub(crate) fn test_handle(core: Arc<Self>) -> ArchitectureCoreHandle {
        engine::ArchitectureCoreHandle(core)
    }
}

mod engine {
    use super::*;
    use crate::store::semantic_display::{ArchitectureSemanticCounts, ArchitectureSemanticSources};
    use anyhow::{Context, ensure};
    #[cfg(feature = "test-support")]
    use serde::Serialize;
    use std::collections::BTreeSet;

    /// The caller supplies context and a base, not an eligibility policy. References to the
    /// store/config/progress are not references into the owned native snapshot.
    pub(crate) struct ArchitectureReadA<'a> {
        pub(crate) input: ArchitectureInput,
        pub(crate) store: &'a Store,
        pub(crate) config: Option<&'a Config>,
        pub(crate) measure: bool,
        pub(crate) progress: &'a (dyn Fn(ArchitectureProgress) + Sync),
        pub(crate) trace: &'a Mutex<crate::references::ReferenceReplayTrace>,
        /// Captured by the requester and explicitly applied on each compute worker.
        #[cfg(feature = "test-support")]
        pub(crate) work_limit: crate::references::ReferenceWorkLimitForTests,
    }

    pub(crate) struct ArchitectureBuildPlan<'a> {
        pub(super) read_a: ArchitectureReadA<'a>,
        base: Option<Arc<ArchitectureCore>>,
        pub(super) changed: dependencies::ChangedDocuments,
        references: Option<crate::references::ReferencePreparation>,
        pub(crate) path: ArchitectureBuildPath,
        all_semantic: bool,
    }

    /// Read B owns its admitted rows, not a lease. The pin prevents mixing two admissions.
    pub(crate) struct ArchitectureReadB {
        pub(super) pin: IndexPin,
        pub(super) documents: Vec<crate::references::DocumentSemantic>,
        pub(super) counts: ArchitectureSemanticCounts,
    }

    #[derive(Debug)]
    pub(crate) struct ReferenceWorkMargin;
    impl std::fmt::Display for ReferenceWorkMargin {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("incremental reference work margin")
        }
    }
    impl std::error::Error for ReferenceWorkMargin {}

    /// [`prepare_architecture_from`] with at most one base.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn prepare_architecture<'a>(
        read_a: ArchitectureReadA<'a>,
        base: Option<Arc<ArchitectureCore>>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<super::ArchitectureBuildPlan<'a>> {
        prepare_architecture_from(read_a, base.into_iter().collect(), check)
    }

    /// Plans a build on whichever retained base leaves the fewest documents dirty (#1313),
    /// the newest first among equals. Every base gives the same result (the verify oracle
    /// compares each with a full build); a better base only does less work. When a slow
    /// semantic catch-up let the intermediate native revision's full build finish, its
    /// catch-up revision rebases on the core before the edit, not on that build.
    pub(crate) fn prepare_architecture_from<'a>(
        mut read_a: ArchitectureReadA<'a>,
        bases: Vec<Arc<ArchitectureCore>>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<super::ArchitectureBuildPlan<'a>> {
        #[cfg(feature = "test-support")]
        let _work_limit = read_a.work_limit.apply();
        check()?;
        // References resolve through the build's rules file specifiers (#1131).
        if let Some(config) = read_a.config {
            read_a.input.snapshot.specifiers = config.specifiers().to_vec();
        }
        (read_a.progress)(ArchitectureProgress {
            phase: "resolving",
            completed: 0,
            total: read_a.input.snapshot.documents.len(),
        });
        // Bases are newest first. The newest base the build can go incremental on is built
        // on: an older one is compared only when every newer one needs a full build, so the
        // ordinary edit compares against one base, as with one retained core. When none can
        // be built on, the newest base's own full reason stands.
        let mut plan = ArchitectureBuildPlan {
            path: ArchitectureBuildPath::Full(FullReason::NoBase),
            changed: dependencies::ChangedDocuments::default(),
            references: None,
            all_semantic: true,
            base: bases.first().cloned(),
            read_a: {
                // Clean payloads will not be read, but producer selection, projection
                // counts and the complete declaration eligibility index must be current.
                for doc in &mut read_a.input.snapshot.documents {
                    let state = read_a
                        .input
                        .fingerprints
                        .semantic_states
                        .get(&doc.key)
                        .context("missing architecture semantic state")?;
                    doc.semantic.producer_id = state.default_producer.clone();
                    doc.semantic.projection = state.projection.clone();
                    doc.semantic.boundary = state
                        .projection
                        .as_ref()
                        .is_some_and(|projection| projection.semantic_status.is_pending());
                }
                read_a
            },
        };
        // The first catalog that differs from a base's, in the gates' order. A changed Rust
        // catalog alone builds incrementally, and every clean source must then resolve as it
        // did (#1681); with any other catalog changed too, it stays the reason.
        let catalog_change =
            |base: &ArchitectureCore,
             changed: &dependencies::ChangedDocuments,
             references: &crate::references::ReferencePreparation| {
                if changed.native.is_empty() {
                    return None;
                }
                let reason = [
                    (
                        references.rust_digest,
                        base.dependencies.rust_catalog,
                        FullReason::RustCatalogChanged,
                    ),
                    (
                        references.python_digest,
                        base.dependencies.python_catalog,
                        FullReason::PythonCatalogChanged,
                    ),
                    (
                        references.javascript_digest,
                        base.dependencies.javascript_catalog,
                        FullReason::JavascriptCatalogChanged,
                    ),
                    (
                        references.java_digest,
                        base.dependencies.java_catalog,
                        FullReason::JavaCatalogChanged,
                    ),
                ]
                .into_iter()
                .find_map(|(current, old, reason)| (current != old).then_some(reason));
                match reason {
                    Some(FullReason::RustCatalogChanged) => [
                        (references.python_digest, base.dependencies.python_catalog),
                        (
                            references.javascript_digest,
                            base.dependencies.javascript_catalog,
                        ),
                        (references.java_digest, base.dependencies.java_catalog),
                    ]
                    .into_iter()
                    .any(|(current, old)| current != old)
                    .then_some(FullReason::RustCatalogChanged),
                    reason => reason,
                }
            };
        let mut newest_reason = None;
        let mut chosen = None;
        for (i, base) in bases.iter().enumerate() {
            let changed = match dependencies::changed_documents(
                &plan.read_a.input.snapshot,
                &plan.read_a.input.fingerprints,
                Some(&base.dependencies),
            )? {
                Ok(changed) => changed,
                Err(reason) => {
                    newest_reason.get_or_insert(reason);
                    continue;
                }
            };
            let syntax = plan.read_a.input.kept.as_ref().and_then(|slot| {
                slot.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .syntax
                    .clone()
            });
            let versions = plan.read_a.input.kept_versions();
            let mut references = crate::references::prepare_incremental(
                &plan.read_a.input.snapshot,
                versions
                    .as_deref()
                    .map(|versions| crate::references::KeptRead {
                        syntax: syntax.as_deref(),
                        versions,
                        dirty: &changed.dirty,
                    }),
                check,
            )?;
            drop(syntax);
            plan.read_a.input.keep_syntax(references.kept.take());
            match catalog_change(base, &changed, &references) {
                Some(reason) => {
                    newest_reason.get_or_insert(reason);
                }
                None => {
                    references.rust_catalog_changed =
                        references.rust_digest != base.dependencies.rust_catalog;
                    chosen = Some((i, changed, references));
                    break;
                }
            }
        }
        let Some((chosen, changed, references)) = chosen else {
            if let Some(reason) = newest_reason {
                plan.path = ArchitectureBuildPath::Full(reason);
            }
            return Ok(plan);
        };
        plan.base = Some(bases[chosen].clone());
        plan.all_semantic = plan.read_a.config.is_some_and(Config::has_rules)
            && plan
                .read_a
                .input
                .fingerprints
                .semantic_states
                .values()
                .any(|state| {
                    !state
                        .projection
                        .as_ref()
                        .is_some_and(|projection| projection.semantic_status.is_pending())
                        && state.tuple.as_ref().is_some_and(|tuple| {
                            tuple.selected
                                && matches!(tuple.state.as_str(), "complete" | "partial")
                                && tuple.payload_id.is_some()
                        })
                });
        plan.path = ArchitectureBuildPath::Incremental {
            dirty: changed.dirty.iter().cloned().collect(),
            patched: changed.patched.iter().cloned().collect(),
            reused: changed.reused.iter().cloned().collect(),
        };
        plan.changed = changed;
        plan.references = Some(references);
        Ok(plan)
    }

    impl ArchitectureBuildPlan<'_> {
        /// The pin of the retained core this plan builds on, if any.
        pub(crate) fn base_pin(&self) -> Option<IndexPin> {
            self.base.as_ref().map(|base| base.pin)
        }

        pub(crate) fn semantic_keys(&self) -> Vec<DocumentKey> {
            if self.all_semantic {
                self.read_a
                    .input
                    .fingerprints
                    .documents
                    .keys()
                    .cloned()
                    .collect()
            } else {
                self.changed.dirty.iter().cloned().collect()
            }
        }
    }

    impl EvidenceResponse {
        /// This admitted read ends before finish executes any resolver or measurement.
        pub(crate) fn architecture_plan_read_b(
            &self,
            plan: &mut ArchitectureBuildPlan<'_>,
            check: &mut (impl FnMut() -> Result<()> + Send),
        ) -> Result<super::ArchitectureReadB> {
            let total = plan.read_a.input.snapshot.documents.len();
            (plan.read_a.progress)(ArchitectureProgress {
                phase: "resolving",
                completed: 0,
                total,
            });
            let selection = if plan.all_semantic {
                ArchitectureSemanticSources::All
            } else {
                let base = plan.base.as_ref().expect("selective read has a base");
                ArchitectureSemanticSources::Sources {
                    keys: plan.changed.dirty.clone(),
                    retained: base
                        .dependencies
                        .order
                        .iter()
                        .zip(&base.dependencies.documents)
                        .filter(|(key, _)| !plan.changed.dirty.contains(*key))
                        .map(|(key, document)| (key.clone(), document.semantic))
                        .collect(),
                }
            };
            let counts = self
                .architecture_semantic_for_sources(
                    &mut plan.read_a.input.snapshot,
                    selection,
                    check,
                )
                .map_err(|error| self.store.report_index_failure(error))?;
            Ok(ArchitectureReadB {
                pin: plan.read_a.input.snapshot.pin,
                documents: plan
                    .read_a
                    .input
                    .snapshot
                    .documents
                    .iter_mut()
                    .map(|doc| std::mem::take(&mut doc.semantic))
                    .collect(),
                counts,
            })
        }
    }

    pub(crate) fn finish_architecture(
        mut plan: ArchitectureBuildPlan<'_>,
        read_b: ArchitectureReadB,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<ArchitectureCore> {
        #[cfg(feature = "test-support")]
        let _work_limit = plan.read_a.work_limit.apply();
        check()?;
        ensure!(
            read_b.pin == plan.read_a.input.snapshot.pin,
            "architecture read B pin"
        );
        ensure!(
            read_b.documents.len() == plan.read_a.input.snapshot.documents.len(),
            "architecture read B inventory"
        );
        for (doc, semantic) in plan
            .read_a
            .input
            .snapshot
            .documents
            .iter_mut()
            .zip(read_b.documents)
        {
            doc.semantic = semantic;
        }
        plan.read_a.input.semantic_counts = read_b.counts;
        let ArchitectureReadA {
            input,
            store,
            config,
            measure,
            progress,
            trace,
            // The test-support `work_limit`, applied above. An attribute on the
            // field would be a syntax error to tree-sitter-rust 0.24.2 (#1328).
            ..
        } = plan.read_a;
        let Some(prepared) = plan.references else {
            let limit = crate::references::work::reference_limit(
                input.snapshot.documents.len(),
                crate::references::work::snapshot_bytes(&input.snapshot, check)?,
            );
            let core = ArchitectureCore::compute(store, input, config, measure, check, progress)?;
            *trace.lock().unwrap_or_else(|error| error.into_inner()) = core
                .references
                .full_trace(limit, crate::parallel::default_workers());
            return Ok(core);
        };
        let limit = prepared.limit;
        let base = plan.base.as_ref().context("incremental base")?;
        let completed = crate::references::finish_incremental(
            &input.snapshot,
            prepared,
            &base.references,
            &plan.changed.dirty,
            &plan.changed.patched,
            check,
        )?;
        #[cfg(feature = "test-support")]
        architecture_references_completed(completed.trace.clone());
        let margin = base
            .dependencies
            .order
            .iter()
            .zip(&base.dependencies.documents)
            .filter(|(key, _)| plan.changed.dirty.contains(*key))
            .try_fold(completed.trace.executed_work, |work, (_, doc)| {
                work.checked_add(doc.references.work)
            });
        *trace.lock().unwrap_or_else(|error| error.into_inner()) = completed.trace;
        let margin = margin.context("incremental reference work margin overflow")?;
        if margin > limit {
            return Err(super::ReferenceWorkMargin.into());
        }
        ArchitectureCore::complete(
            input,
            completed.references,
            CoreCompletion {
                store,
                config,
                measure,
                progress,
            },
            Some((base, &plan.changed.native)),
            check,
        )
    }

    #[cfg(feature = "test-support")]
    #[derive(Clone)]
    pub struct ArchitectureCoreHandle(pub(super) Arc<ArchitectureCore>);

    #[cfg(feature = "test-support")]
    pub struct ArchitectureCoreWeak(std::sync::Weak<ArchitectureCore>);
    #[cfg(feature = "test-support")]
    impl ArchitectureCoreWeak {
        pub fn is_alive(&self) -> bool {
            self.0.strong_count() != 0
        }
    }

    #[cfg(feature = "test-support")]
    #[derive(Debug, Serialize)]
    pub struct ArchitectureSharing {
        pub source: bool,
        pub metric: bool,
        pub dependency: bool,
        pub fingerprint: bool,
        pub references: bool,
        pub endpoints: bool,
        pub plan: bool,
    }

    #[cfg(feature = "test-support")]
    impl ArchitectureCoreHandle {
        pub fn canonical(&self) -> Result<serde_json::Value> {
            self.0.canonical()
        }
        pub fn downgrade(&self) -> super::ArchitectureCoreWeak {
            ArchitectureCoreWeak(Arc::downgrade(&self.0))
        }
        pub fn pin(&self) -> IndexPin {
            self.0.pin
        }
        /// How often the whole checkout was projected from this core (#1562), by the owner
        /// or by any read: the cost a read that only assigns apps must not repeat.
        pub fn whole_projections(&self) -> usize {
            self.0
                .app_part
                .whole_projections
                .load(std::sync::atomic::Ordering::Acquire)
        }
        /// How often a rules diff evaluated this core rather than take the evaluation it
        /// keeps (#1536).
        pub fn diff_check_evaluations(&self) -> usize {
            self.0.diff_check_evaluations_for_tests()
        }
        pub fn sharing(&self, other: &Self) -> BTreeMap<DocumentKey, super::ArchitectureSharing> {
            let old = &other.0;
            self.0
                .dependencies
                .order
                .iter()
                .zip(&self.0.dependencies.documents)
                .enumerate()
                .filter_map(|(i, (key, document))| {
                    let j = old.dependencies.order.binary_search(key).ok()?;
                    let before = &old.dependencies.documents[j];
                    Some((
                        key.clone(),
                        ArchitectureSharing {
                            source: self.0.references.source_shared(i, &old.references, j),
                            metric: self
                                .0
                                .metrics_if_computed()
                                .and_then(|metrics| metrics.get(key))
                                .zip(
                                    old.metrics_if_computed()
                                        .and_then(|metrics| metrics.get(key)),
                                )
                                .is_some_and(|(a, b)| Arc::ptr_eq(a, b)),
                            dependency: Arc::ptr_eq(document, before),
                            fingerprint: Arc::ptr_eq(&document.fingerprint, &before.fingerprint),
                            references: Arc::ptr_eq(&document.references, &before.references),
                            endpoints: Arc::ptr_eq(
                                &document.references.endpoints,
                                &before.references.endpoints,
                            ),
                            plan: document
                                .references
                                .plan
                                .as_ref()
                                .zip(before.references.plan.as_ref())
                                .is_some_and(|(a, b)| Arc::ptr_eq(a, b)),
                        },
                    ))
                })
                .collect()
        }
    }

    #[cfg(feature = "test-support")]
    pub struct ArchitectureBuildForTests {
        pub core: ArchitectureCoreHandle,
        pub path: ArchitectureBuildPath,
        pub semantic_sources: Vec<DocumentKey>,
        pub measured_sources: Vec<DocumentKey>,
        pub progress: Vec<ArchitectureProgress>,
        pub references: crate::references::ReferenceReplayTrace,
        /// The supplied base the plan built on, if any.
        pub base: Option<IndexPin>,
    }

    #[cfg(feature = "test-support")]
    pub(super) fn retryable_incremental_error(error: &anyhow::Error) -> bool {
        !error.to_string().starts_with("cancelled")
            && !crate::store::transient_storage_contention(error)
    }

    #[cfg(feature = "test-support")]
    impl Store {
        /// Direct supplied-base engine adapter. It owns no cache and retains no native input.
        #[doc(hidden)]
        pub fn architecture_build_for_tests(
            &self,
            base: Option<&super::ArchitectureCoreHandle>,
            config: Option<&Config>,
        ) -> Result<super::ArchitectureBuildForTests> {
            self.architecture_build_on_bases_for_tests(base.as_slice(), config)
        }

        /// The same adapter with several supplied bases, newest first, as the owner passes
        /// its retained cores (#1313).
        #[doc(hidden)]
        pub fn architecture_build_on_bases_for_tests(
            &self,
            bases: &[&super::ArchitectureCoreHandle],
            config: Option<&Config>,
        ) -> Result<super::ArchitectureBuildForTests> {
            let work_limit = crate::references::ReferenceWorkLimitForTests::capture();
            let _work_limit = work_limit.apply();
            let mut observer =
                ArchitectureExecutionObserver::new(ArchitectureExecutionBranch::Candidate, None);
            let mut scope = Some(observer.enter());
            let progress = Mutex::new(Vec::new());
            let report = |value| {
                progress
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(value)
            };
            let trace = Mutex::new(Default::default());
            let response = self.evidence_response()?;
            let pin = response.selected_pin(None)?;
            let input = response.architecture_native_input(pin, &mut || Ok(()), &report)?;
            let input = response.finish(input)?;
            drop(response);
            let mut path = None;
            let mut chosen = None;
            let mut semantic_sources = Vec::new();
            let computed = (|| {
                let mut plan = super::prepare_architecture_from(
                    super::ArchitectureReadA {
                        input,
                        store: self,
                        config,
                        measure: true,
                        progress: &report,
                        trace: &trace,
                        work_limit,
                    },
                    bases.iter().map(|handle| handle.0.clone()).collect(),
                    &mut || Ok(()),
                )?;
                chosen = plan.base_pin();
                path = Some(plan.path.clone());
                semantic_sources = plan.semantic_keys();
                let response = self.evidence_response()?;
                let read_b = response
                    .architecture_plan_read_b(&mut plan, &mut || Ok(()))
                    .and_then(|read_b| response.finish(read_b));
                drop(response);
                super::finish_architecture(plan, read_b?, &mut || Ok(()))
            })();
            let core = match computed {
                Ok(core) => core,
                Err(error)
                    if !bases.is_empty()
                        && path.as_ref().is_none_or(|path| {
                            matches!(path, ArchitectureBuildPath::Incremental { .. })
                        })
                        && retryable_incremental_error(&error) =>
                {
                    drop(scope.take());
                    observer = ArchitectureExecutionObserver::new(
                        ArchitectureExecutionBranch::Retry,
                        None,
                    );
                    scope = Some(observer.enter());
                    path = Some(ArchitectureBuildPath::Full(
                        if error.downcast_ref::<ReferenceWorkMargin>().is_some() {
                            FullReason::ReferenceWorkMargin
                        } else {
                            FullReason::IncrementalFailure
                        },
                    ));
                    let response = self.evidence_response()?;
                    let input = response.architecture_input(pin, &mut || Ok(()), &report)?;
                    semantic_sources = input.fingerprints.documents.keys().cloned().collect();
                    let input = response.finish(input)?;
                    drop(response);
                    let limit = crate::references::work::reference_limit(
                        input.snapshot.documents.len(),
                        crate::references::work::snapshot_bytes(&input.snapshot, &mut || Ok(()))?,
                    );
                    let core = ArchitectureCore::compute(
                        self,
                        input,
                        config,
                        true,
                        &mut || Ok(()),
                        &report,
                    )?;
                    *trace.lock().unwrap_or_else(|error| error.into_inner()) = core
                        .references
                        .full_trace(limit, crate::parallel::default_workers());
                    core
                }
                Err(error) => return Err(error),
            };
            let path = path.context("completed architecture build path")?;
            let execution = observer.snapshot();
            drop(scope);
            let mut references = execution.references.unwrap_or_default();
            references.file_references = execution.file_references;
            Ok(ArchitectureBuildForTests {
                core: ArchitectureCore::test_handle(Arc::new(core)),
                path,
                semantic_sources,
                measured_sources: execution.measured_sources,
                progress: progress.into_inner().unwrap_or_else(|e| e.into_inner()),
                references,
                base: chosen,
            })
        }
    }

    pub(super) fn measure_changed_documents(
        store: &Store,
        snapshot: &crate::references::Snapshot,
        regions: &[Vec<crate::native_records::ControlRegion>],
        base: &ArchitectureMetrics,
        changed: &BTreeSet<DocumentKey>,
        check: &mut (impl FnMut() -> Result<()> + Send),
        report: &(dyn Fn(ArchitectureProgress) + Sync),
    ) -> Result<ArchitectureMetrics> {
        let mut metrics: BTreeMap<_, _> = base
            .iter()
            .filter(|(key, _)| !changed.contains(*key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let total = snapshot.documents.len();
        report(ArchitectureProgress {
            phase: "measuring",
            completed: metrics.len(),
            total,
        });
        let mut order: Vec<_> = snapshot
            .documents
            .iter()
            .enumerate()
            .filter(|(_, doc)| changed.contains(&doc.key))
            .collect();
        order.sort_by_key(|(_, doc)| &doc.key);
        let cancelled = MetricsReadCheck {
            check: Mutex::new(check),
            failure: Mutex::new(None),
            stopped: AtomicBool::new(false),
        };
        for (i, doc) in order {
            let calls = std::cell::Cell::new(0);
            let expired = || cancelled.expired_every(&calls, METRICS_WORKER_CHECK_EVERY);
            let result = store.metrics_document(
                &doc.key,
                &doc.file,
                &doc.declarations,
                &doc.calls,
                &regions[i],
                snapshot.evidence_gaps.contains_key(&doc.key),
                &expired,
            );
            let MetricsComputedDocument {
                computed,
                physical_lines,
                physical_bytes,
                file_role,
            } = match result {
                Ok(result) => result,
                Err(MetricsDocumentFailure::Read(error)) => {
                    return cancelled.result(Err(store.report_index_failure(error)));
                }
                Err(MetricsDocumentFailure::Other(error)) => return cancelled.result(Err(error)),
                Err(MetricsDocumentFailure::Stopped) => {
                    return cancelled.result(Err(anyhow::anyhow!("cancelled")));
                }
            };
            let gap = computed.gap().cloned();
            #[cfg(feature = "test-support")]
            architecture_execution_event(ArchitectureExecutionEvent::BeforeMetricCommit, &doc.key)?;
            let rows = computed
                .commit(&mut store.metrics_memo.lock().unwrap_or_else(|e| e.into_inner()))?;
            metrics.insert(
                doc.key.clone(),
                Arc::new(MetricsDocument {
                    rows,
                    gap,
                    physical_lines,
                    physical_bytes,
                    file_role,
                }),
            );
            #[cfg(feature = "test-support")]
            architecture_execution_event(ArchitectureExecutionEvent::MetricCommit, &doc.key)?;
            report(ArchitectureProgress {
                phase: "measuring",
                completed: metrics.len(),
                total,
            });
        }
        cancelled.check()?;
        Ok(metrics)
    }
}

impl ArchitectureCore {
    /// Every part of this core in one canonical value (#1301): two cores are equal when every
    /// read answers the same from them. The summary cache is left out; reads fill it. So are
    /// the app assignment and the rules diff's evaluation, which are computed from the
    /// compared parts.
    pub(crate) fn canonical(&self) -> Result<serde_json::Value> {
        use serde_json::json;
        // Exhaustive, so a new field fails to compile until it is compared.
        let Self {
            pin,
            references,
            rules,
            metrics,
            app_candidates,
            interfaces,
            summaries: _,
            dependencies,
            specifiers,
            semantic_standing,
            app_part: _,
            diff_check: _,
        } = self;
        let failure = |failure: &CoreFailure| {
            let CoreFailure {
                rule,
                integrity,
                message,
            } = failure;
            json!({"failure": {"rule": rule, "integrity": integrity, "message": message}})
        };
        let rules = rules.as_ref().map(|RulesPart { content_hash, base }| {
            json!({
                "contentHash": content_hash,
                "base": base.as_ref().map_or_else(failure, RulesBase::canonical),
            })
        });
        let metrics = metrics.as_ref().map(|metrics| match metrics {
            Ok(metrics) => metrics
                .iter()
                .map(|(key, document)| {
                    let MetricsDocument {
                        rows,
                        gap,
                        physical_lines,
                        physical_bytes,
                        file_role,
                    } = document.as_ref();
                    let rows: Vec<_> = rows.iter().map(canonical_metric_row).collect();
                    json!([key, rows, gap, physical_lines, physical_bytes, file_role])
                })
                .collect(),
            Err(error) => failure(error),
        });
        let (app_candidates, nested_candidates) = match app_candidates {
            Ok(crate::apps::Candidates {
                manifests,
                within,
                nested,
            }) => (
                manifests
                    .iter()
                    .map(|(path, outcome)| json!([path, format!("{outcome:?}")]))
                    .collect::<serde_json::Value>(),
                json!([
                    within,
                    nested
                        .iter()
                        .map(|candidate| format!("{candidate:?}"))
                        .collect::<Vec<_>>(),
                ]),
            ),
            Err(error) => (failure(error), serde_json::Value::Null),
        };
        let interfaces = interfaces.as_ref().map(|interfaces| match interfaces {
            Ok(crate::interfaces::Extraction {
                routes,
                calls,
                matched,
                callees,
                test_calls,
                test_matched,
            }) => json!({
                "routes": routes.iter().map(|route| format!("{route:?}")).collect::<Vec<_>>(),
                "calls": calls.iter().map(|call| format!("{call:?}")).collect::<Vec<_>>(),
                "matched": matched.iter().map(|m| format!("{m:?}")).collect::<Vec<_>>(),
                "callees": callees,
                "testCalls": test_calls.iter().map(|call| format!("{call:?}")).collect::<Vec<_>>(),
                "testMatched": test_matched.iter().map(|m| format!("{m:?}")).collect::<Vec<_>>(),
            }),
            Err(error) => failure(error),
        });
        Ok(json!({
            "pin": pin,
            "references": references.canonical()?,
            "rules": rules,
            "metrics": metrics,
            "appCandidates": app_candidates,
            "nestedAppCandidates": nested_candidates,
            "interfaces": interfaces,
            "dependencies": dependencies.canonical(),
            "specifiers": specifiers
                .iter()
                .map(|mapping| {
                    json!([mapping.prefix, mapping.dir, mapping.suffix, mapping.exact])
                })
                .collect::<Vec<_>>(),
            "semanticStanding": semantic_standing
                .iter()
                .map(|((language, path), standing)| json!([language, path, format!("{standing:?}")]))
                .collect::<Vec<_>>(),
        }))
    }
}

/// A document's producer evidence standing (#1373): what its selected coverage tuple serves.
/// A pending projection serves none; an older basis serves projected evidence.
fn semantic_standing(
    state: &crate::architecture_inputs::SemanticInputState,
) -> crate::rules::SemanticStanding {
    use crate::rules::SemanticStanding;
    let current = match state.tuple.as_ref().filter(|tuple| tuple.selected) {
        Some(tuple) if tuple.state == "complete" => SemanticStanding::Complete,
        Some(tuple) if tuple.state == "partial" => SemanticStanding::Partial,
        _ => return SemanticStanding::None,
    };
    match &state.projection {
        None => current,
        Some(projection) if projection.semantic_status.is_pending() => SemanticStanding::None,
        Some(_) => SemanticStanding::Projected,
    }
}

/// One Architecture read for tests: each document's path and semantic rows, in debug form,
/// and the canonical core computed from them.
#[cfg(feature = "test-support")]
pub type ArchitectureReadForTests = (Vec<(String, String)>, serde_json::Value);

#[cfg(feature = "test-support")]
impl Store {
    /// Exercise the existing scoped fallback without selecting or activating a runtime owner.
    #[doc(hidden)]
    pub fn architecture_scoped_response_for_tests(
        &self,
        kind: &str,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let response = self.evidence_response()?;
        let parsed = EvidenceResponse::architecture_arguments(kind, arguments)?;
        let config = response.architecture_config(kind, &parsed)?;
        let payload = response.architecture_response_scoped(
            kind,
            arguments,
            &parsed,
            config.as_ref(),
            &mut || Ok(()),
        )?;
        response.finish(payload)
    }

    /// Read-A identities from an admitted captured revision; no source text is retained.
    #[doc(hidden)]
    pub fn architecture_fingerprints_for_tests(
        &self,
        pin: Option<IndexPin>,
    ) -> Result<crate::architecture_inputs::ArchitectureFingerprints> {
        let response = self.evidence_response()?;
        let (_, _, fingerprints) =
            response.architecture_read_a_fingerprinted(pin, &mut || Ok(()), &|_, _| {})?;
        response.finish(fingerprints)
    }

    /// Admitted captured inputs for comparing full and scoped reference construction.
    /// The transaction ends before either resolver runs.
    #[doc(hidden)]
    pub fn architecture_reference_snapshot_for_tests(&self) -> Result<crate::references::Snapshot> {
        let response = self.evidence_response()?;
        let pin = response.selected_pin(None)?;
        let snapshot = response.architecture_snapshot_for_tests(pin)?;
        response.finish(snapshot)
    }

    /// The head's Architecture read and core twice (#1301): read A and read B in one
    /// transaction, then each in its own. For each: every document's path and semantic rows,
    /// in debug form, and the canonical core computed from them, with metrics and no rules.
    #[doc(hidden)]
    pub fn architecture_split_reads_for_tests(&self) -> Result<[ArchitectureReadForTests; 2]> {
        let read = |split: bool| -> Result<_> {
            let response = self.evidence_response()?;
            let pin = response.selected_pin(None)?;
            let input = if split {
                let mut input = response.architecture_native_input(pin, &mut || Ok(()), &|_| {})?;
                response.finish(())?;
                drop(response);
                let response = self.evidence_response()?;
                response.architecture_semantic_input(&mut input, &mut || Ok(()))?;
                response.finish(input)?
            } else {
                let input = response.architecture_input(pin, &mut || Ok(()), &|_| {})?;
                response.finish(input)?
            };
            let semantic = input
                .snapshot
                .documents
                .iter()
                .map(|document| {
                    (
                        document.key.path.clone(),
                        format!("{:?}", document.semantic),
                    )
                })
                .collect();
            let core = ArchitectureCore::compute(self, input, None, true, &mut || Ok(()), &|_| {})?;
            Ok((semantic, core.canonical()?))
        };
        Ok([read(false)?, read(true)?])
    }
}

/// Every field of one metric row, including `name` and `kind`, which its JSON skips and the
/// top-cognitive answer reads.
fn canonical_metric_row(row: &DeclarationMetrics) -> serde_json::Value {
    // Exhaustive, so a new field fails to compile until it is compared.
    let DeclarationMetrics {
        role,
        source_set_id,
        language,
        path,
        sid,
        range,
        name,
        kind,
        metrics,
    } = row;
    serde_json::json!({
        "role": role,
        "sourceSetId": source_set_id,
        "language": language,
        "path": path,
        "sid": sid,
        "range": range,
        "name": name,
        "kind": kind,
        "metrics": metrics,
    })
}

/// The JSON pointer of the first place `left` and `right` differ, in key and index order.
pub(crate) fn first_difference(
    left: &serde_json::Value,
    right: &serde_json::Value,
) -> Option<String> {
    use serde_json::Value;
    match (left, right) {
        (Value::Object(left_map), Value::Object(right_map)) => {
            let keys: std::collections::BTreeSet<&String> =
                left_map.keys().chain(right_map.keys()).collect();
            keys.into_iter()
                .find_map(|key| match (left_map.get(key), right_map.get(key)) {
                    (Some(l), Some(r)) => {
                        first_difference(l, r).map(|rest| format!("/{key}{rest}"))
                    }
                    _ => Some(format!("/{key}")),
                })
        }
        (Value::Array(left_items), Value::Array(right_items)) => left_items
            .iter()
            .zip(right_items)
            .enumerate()
            .find_map(|(index, (l, r))| {
                first_difference(l, r).map(|rest| format!("/{index}{rest}"))
            })
            .or_else(|| {
                (left_items.len() != right_items.len())
                    .then(|| format!("/{}", left_items.len().min(right_items.len())))
            }),
        _ => (left != right).then(String::new),
    }
}

/// A part's outcome: a repeating failure is kept as the part's result, any other is returned.
fn kept<T>(outcome: Result<T>) -> Result<std::result::Result<T, CoreFailure>> {
    match outcome {
        Ok(value) => Ok(Ok(value)),
        Err(error) if CoreFailure::repeats(&error) => Ok(Err(CoreFailure::of(&error))),
        Err(error) => Err(error),
    }
}

/// Whether a core extracts interfaces (#788): when its detected plus authored apps number two
/// or more, or (#1273) its rules file has a resource rule, which reads client calls within
/// one app too. Otherwise its extraction is empty without being read (#851).
pub(crate) fn interfaces_extracted(
    config: Option<&Config>,
    candidates: &crate::apps::Candidates,
) -> bool {
    detected_apps(candidates) + config.map_or(0, Config::authored_app_count) >= 2
        || config.is_some_and(Config::has_resource_rules)
}

/// How many manifests detect an app.
fn detected_apps(candidates: &crate::apps::Candidates) -> usize {
    candidates
        .manifests
        .iter()
        .filter(|(_, outcome)| matches!(outcome, crate::apps::Outcome::App(_)))
        .count()
        // #1569: each nested app candidate may be an app.
        + candidates.nested.len()
}

/// Metrics of the documents already read, in parallel. Each measured document advances
/// `report` (#798), counted and reported under one lock so the published count only grows.
fn measure_documents(
    store: &Store,
    snapshot: &crate::references::Snapshot,
    regions: &[Vec<crate::native_records::ControlRegion>],
    check: &mut (impl FnMut() -> Result<()> + Send),
    report: &(dyn Fn(ArchitectureProgress) + Sync),
) -> Result<ArchitectureMetrics> {
    let total = snapshot.documents.len();
    let measured = Mutex::new(0usize);
    let progress = MetricsReadCheck {
        check: Mutex::new(check),
        failure: Mutex::new(None),
        stopped: AtomicBool::new(false),
    };
    let indexes: Vec<usize> = (0..snapshot.documents.len()).collect();
    #[cfg(feature = "test-support")]
    let observer = ArchitectureExecutionObserver::current();
    let outcomes = crate::parallel::map_ordered(
        &indexes,
        crate::parallel::default_workers(),
        &progress.stopped,
        |_, &index| {
            let document = &snapshot.documents[index];
            let calls = std::cell::Cell::new(0);
            let expired = || progress.expired_every(&calls, METRICS_WORKER_CHECK_EVERY);
            let measure = || {
                store.metrics_document(
                    &document.key,
                    &document.file,
                    &document.declarations,
                    &document.calls,
                    &regions[index],
                    snapshot.evidence_gaps.contains_key(&document.key),
                    &expired,
                )
            };
            #[cfg(feature = "test-support")]
            let outcome = observer
                .as_ref()
                .map_or(Ok(()), |observer| {
                    observer.event(ArchitectureExecutionEvent::MetricWorker, &document.key)
                })
                .map_err(MetricsDocumentFailure::Other)
                .and_then(|()| measure());
            #[cfg(not(feature = "test-support"))]
            let outcome = measure();
            let mut measured = measured.lock().unwrap_or_else(|e| e.into_inner());
            *measured += 1;
            report(ArchitectureProgress {
                phase: "measuring",
                completed: *measured,
                total,
            });
            outcome
        },
    );
    let mut documents = BTreeMap::new();
    for (document, outcome) in snapshot.documents.iter().zip(outcomes) {
        let MetricsComputedDocument {
            computed,
            physical_lines,
            physical_bytes,
            file_role,
        } = match outcome {
            Some(Ok(computed)) => computed,
            Some(Err(MetricsDocumentFailure::Read(error))) => {
                return progress.result(Err(store.report_index_failure(error)));
            }
            Some(Err(MetricsDocumentFailure::Other(error))) => {
                return progress.result(Err(error));
            }
            Some(Err(MetricsDocumentFailure::Stopped)) | None => {
                return progress.result(Err(anyhow::anyhow!("cancelled")));
            }
        };
        let gap = computed.gap().cloned();
        #[cfg(feature = "test-support")]
        architecture_execution_event(
            ArchitectureExecutionEvent::BeforeMetricCommit,
            &document.key,
        )?;
        let rows =
            computed.commit(&mut store.metrics_memo.lock().unwrap_or_else(|e| e.into_inner()))?;
        documents.insert(
            document.key.clone(),
            Arc::new(MetricsDocument {
                rows,
                gap,
                physical_lines,
                physical_bytes,
                file_role,
            }),
        );
        #[cfg(feature = "test-support")]
        architecture_execution_event(ArchitectureExecutionEvent::MetricCommit, &document.key)?;
    }
    progress.check()?;
    Ok(documents)
}

#[cfg(all(test, feature = "test-support"))]
#[path = "architecture_core_tests.rs"]
mod canonical_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeating_part_error_is_kept_and_answered_again_and_any_other_is_returned() {
        let repeats = anyhow::anyhow!("bounded_work: interface extraction budget");
        let failure = kept::<u8>(Err(repeats)).unwrap().unwrap_err();
        assert_eq!(
            failure.error().to_string(),
            "bounded_work: interface extraction budget"
        );
        assert_eq!(failure.error().to_string(), failure.error().to_string());
        assert_eq!(kept(Ok(7)).unwrap().unwrap(), 7);
        for other in ["cancelled", "storage_busy: waiting"] {
            let error = kept::<u8>(Err(anyhow::anyhow!(other))).unwrap_err();
            assert_eq!(error.to_string(), other);
        }
    }
}
