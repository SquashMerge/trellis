//! The Architecture read service: references, rule checks, apps, endpoints, the browser
//! summary and its details, over one admitted response's snapshot.
//!
//! Moved up from `store.rs` (S5, #1045). The methods are still `impl EvidenceResponse`
//! blocks, so they run in the same read transaction and behind the same fence as before.
//! Storage keeps the one real read, `architecture_snapshot_regions`.
mod rust_items;

use crate::architecture_core::{
    self, ArchitectureArguments, ArchitectureCore, ArchitectureProgress, ArchitectureView,
};
use crate::metrics_read::MetricsOptions;
use crate::model::*;
use crate::store::{EvidenceResponse, Store};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

/// How one architecture operation evaluates rules over its references.
type EvaluateRules<'a> = dyn FnMut(
        &crate::rules::Config,
        &crate::references::Projection,
        &mut (dyn FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value>
    + 'a;

/// Whether a failed app assignment is kept with its core (#1562): one the revision and rules
/// file repeat, with the owner's precedence for its own outcome. A stopped build, a read past
/// its deadline or contention is never kept, even over a cause that would repeat.
fn keeps_app_failure(error: &anyhow::Error) -> bool {
    let message = error.to_string();
    !message.starts_with("cancelled")
        && !message.starts_with("deadline_exceeded")
        && !crate::store::cli_read_retryable_contention(error)
        && architecture_core::CoreFailure::repeats(error)
}

/// What every endpoints answer says of its rows (#851).
const ENDPOINTS_LIMITATION: &str = "Endpoints are structural matches of registered routes and client call sites by method and path template, not proof of what runs: a route with no call site, or a call with no route, does not prove it unused or missing.";
/// The note of a checkout whose interfaces were not extracted (#851).
const ENDPOINTS_NOT_EXTRACTED: &str = "not extracted: fewer than two apps";

/// One side of a rules diff: the read it is evaluated in, its rules file and its core, and
/// (#1459) its worktree root when the two sides are different worktrees.
pub(crate) struct DiffInput<'a> {
    pub(crate) response: &'a EvidenceResponse,
    pub(crate) config: &'a crate::rules::Config,
    pub(crate) core: &'a ArchitectureCore,
    pub(crate) workspace: Option<&'a str>,
    /// Whether Explore can show this side's instances: false for a proposal (#1376 part 2) and
    /// for a revision that is not its checkout's admitted head.
    pub(crate) explain: bool,
}

/// #1783: the outbound references of exactly `files`, as `trellis references` answers them,
/// with a header that describes this relation only. A structure view sums the edges, so each
/// keeps one sample site.
pub(crate) fn structure_references(
    core: &ArchitectureCore,
    response: &EvidenceResponse,
    configuration: &ArchitectureConfiguration,
    files: &BTreeSet<String>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<serde_json::Value> {
    let selection = crate::references::DisplaySelection {
        paths: &[],
        prefix: None,
        files: Some(files),
        destinations: None,
        test_features: configuration.test_features(),
        sample_limit: 1,
        checkout_partial_files: false,
        completeness: true,
    };
    // The sums show no site, so none needs its owner's lookup key.
    let documents = &mut crate::references::DisplayDocuments::new(true);
    Ok(core
        .display_references(response, &selection, documents, check)?
        .data)
}

/// One read's live configuration, including captured absence. Consumers must reuse it:
/// falling back to a fresh load would mix mappings, test features and governance.
pub struct ArchitectureConfiguration {
    pin: IndexPin,
    config: Option<crate::rules::Config>,
}

impl ArchitectureConfiguration {
    pub(crate) fn config(&self) -> Option<&crate::rules::Config> {
        self.config.as_ref()
    }

    fn test_features(&self) -> &[String] {
        self.config
            .as_ref()
            .map_or(&[][..], crate::rules::Config::test_features)
    }

    pub fn pin(&self) -> IndexPin {
        self.pin
    }

    pub fn descriptor(&self) -> Option<serde_json::Value> {
        self.config.as_ref().map(crate::rules::descriptor)
    }

    pub fn text(&self) -> Option<&str> {
        self.config
            .as_ref()
            .and_then(crate::rules::Config::root_text)
    }

    pub(crate) fn has_rule_name(&self, name: &str) -> bool {
        self.config
            .as_ref()
            .is_some_and(|config| config.has_rule_name(name))
    }

    /// The authored rule names [`Self::has_rule_name`] matches.
    pub(crate) fn rule_names(&self) -> impl Iterator<Item = &str> {
        self.config
            .iter()
            .flat_map(crate::rules::Config::rule_names)
    }

    /// The same authored names used by the effective checker layer inventory.
    pub(crate) fn layer_names(&self) -> impl Iterator<Item = &str> {
        self.config
            .iter()
            .flat_map(crate::rules::Config::layer_names)
    }
}

/// An ordinal in the complete effective checker inventory, not a durable identifier.
#[derive(Clone, Debug)]
pub struct ArchitectureLayer {
    pub ordinal: usize,
    pub name: String,
    pub apps: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct ArchitectureMembership {
    pub document: crate::native_evidence::DocumentKey,
    pub app: Option<usize>,
    pub layer: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchitectureDependency {
    pub source: usize,
    pub destination: usize,
    pub source_app: Option<usize>,
    pub destination_app: Option<usize>,
}

/// Complete client facts beside the ordinary structural Site DTO. The full caller
/// identity is retained for exact symbol matching, not advertised as an invented Site.
#[derive(Clone, Debug)]
pub struct ArchitectureEndpointSite {
    pub document: crate::native_evidence::DocumentKey,
    pub caller: Option<serde_json::Value>,
    pub value: serde_json::Value,
}

#[derive(Clone, Debug)]
pub struct ArchitectureEndpoint {
    pub ordinal: usize,
    pub value: serde_json::Value,
    /// The captured Handler, including its actual document, byte range and syntax ID.
    pub handler: Option<serde_json::Value>,
    pub sites: Vec<ArchitectureEndpointSite>,
}

pub struct ArchitectureEndpointInventory {
    pub header: serde_json::Value,
    pub items: Vec<ArchitectureEndpoint>,
}

/// Complete governance facts with the checkout-wide header kept once. A retained file
/// projects to the entire ordinary GovernanceData, not a shortened per-path subrecord.
pub struct ArchitectureGovernance {
    header: serde_json::Value,
    paths: Vec<serde_json::Value>,
}

impl ArchitectureGovernance {
    pub fn paths(&self) -> &[serde_json::Value] {
        &self.paths
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub fn row(&self, index: usize) -> Option<serde_json::Value> {
        let path = self.paths.get(index)?;
        let mut data = self.header.clone();
        data["paths"] = serde_json::json!([path]);
        Some(data)
    }
}

impl ArchitectureEndpoint {
    /// Source scope is an either-side witness, before the nested sample is chosen.
    /// The opposite side, total and original order are never narrowed.
    pub fn witnessed_by(&self, sources: &BTreeSet<String>) -> bool {
        self.handler
            .as_ref()
            .and_then(|handler| handler["document"]["path"].as_str())
            .is_some_and(|path| sources.contains(path))
            || self
                .sites
                .iter()
                .any(|site| sources.contains(&site.document.path))
    }

    pub fn row(&self, exact: bool) -> serde_json::Value {
        let mut row = self.value.clone();
        let limit = if exact {
            crate::interfaces::ENDPOINT_SITES
        } else {
            crate::interfaces::LIST_SITES
        };
        row["callSites"] = self
            .sites
            .iter()
            .take(limit)
            .map(|site| site.value.clone())
            .collect();
        row
    }

    /// Complete scoped callers, before the composite caller's offset and limit.
    pub fn scoped_sites(&self, sources: &BTreeSet<String>) -> Vec<&ArchitectureEndpointSite> {
        self.sites
            .iter()
            .filter(|site| sources.contains(&site.document.path))
            .collect()
    }
}

/// Frozen configuration, assignments and owner-published core for one admitted attempt.
/// It owns no connection or lease: the caller retains its original CheckoutEvidence and
/// uses its normal finish fence. No method builds a core or loads checkout configuration.
pub struct ArchitectureContext {
    configuration: Arc<ArchitectureConfiguration>,
    core: Arc<ArchitectureCore>,
    part: Arc<architecture_core::AppPart>,
    apps: serde_json::Value,
    layers: Vec<ArchitectureLayer>,
    memberships: Vec<ArchitectureMembership>,
}

impl ArchitectureContext {
    pub(crate) fn from_published(
        configuration: impl Into<Arc<ArchitectureConfiguration>>,
        core: Arc<ArchitectureCore>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Self> {
        let configuration = configuration.into();
        check()?;
        let config = configuration.config.as_ref();
        if core.pin != configuration.pin
            || core.rules_hash() != config.map(|config| config.content_hash.as_str())
            || core.specifiers() != config.map_or(&[][..], crate::rules::Config::specifiers)
        {
            return Err(Self::building(configuration.pin, config));
        }
        // The owner normally keeps the app part with the core. When it could not (#1562: a
        // failure it does not keep), compute it from the published core as ordinary reads
        // do; answering `building` instead would retry until the deadline.
        let (assignment, part) = EvidenceResponse::app_assignment_at(config, &core, &mut *check)?;
        let apps = EvidenceResponse::app_inventory(&assignment, &part, &mut *check)?;
        let layers: Vec<_> = config
            .map(|config| config.architecture_layers(&part.apps))
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(ordinal, (name, apps))| ArchitectureLayer {
                ordinal,
                name,
                apps,
            })
            .collect();
        let mut memberships = Vec::new();
        for document in core.document_keys() {
            check()?;
            let layer = part
                .layers
                .get(&document.path)
                .and_then(Option::as_ref)
                .and_then(|name| layers.iter().position(|layer| &layer.name == name));
            memberships.push(ArchitectureMembership {
                app: assignment.file(&document.path),
                layer,
                document: document.clone(),
            });
        }
        memberships.sort_by(|left, right| left.document.cmp(&right.document));
        Ok(Self {
            configuration,
            core,
            part,
            apps,
            layers,
            memberships,
        })
    }

    /// The positively allowed layer and app contexts, independent of source scope, whose
    /// source is `layer` or whose source app is `app` when given. Only eligible source
    /// layers are evaluated. Each candidate layer pair, allowed or not, and each emitted
    /// row (a layer with apps contributes one context per app, so a pair of shared layers
    /// yields a product) is charged against `limit`; past it the read fails typed
    /// `bounded_work`, never with a partial relation.
    pub fn dependencies(
        &self,
        layer: Option<usize>,
        app: Option<usize>,
        limit: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Vec<ArchitectureDependency>> {
        let config = self.configuration.config.as_ref();
        let layers = &self.layers;
        let part = &self.part;
        let mut work = crate::references::work::Work::new(limit);
        let mut dependencies = Vec::new();
        if let Some(config) = config {
            let contexts = |layer: usize| -> Vec<Option<usize>> {
                if layers[layer].apps.is_empty() {
                    vec![None]
                } else {
                    layers[layer].apps.iter().copied().map(Some).collect()
                }
            };
            let eligible = |source: usize| {
                layer.is_none_or(|layer| layer == source)
                    && app.is_none_or(|app| layers[source].apps.contains(&app))
            };
            for (source, destination) in
                config.architecture_dependencies(&part.apps, eligible, &mut work, check)?
            {
                for source_app in contexts(source) {
                    if app.is_some_and(|app| Some(app) != source_app) {
                        continue;
                    }
                    for destination_app in contexts(destination) {
                        check()?;
                        ensure!(work.charge(1), "bounded_work: configured dependency rows");
                        dependencies.push(ArchitectureDependency {
                            source,
                            destination,
                            source_app,
                            destination_app,
                        });
                    }
                }
            }
        }
        dependencies.sort_by_key(|pair| {
            (
                pair.source,
                pair.source_app,
                pair.destination,
                pair.destination_app,
            )
        });
        check()?;
        Ok(dependencies)
    }

    /// Full endpoint inventory and every actual client witness, before any target or
    /// source filtering. This projects retained extraction only. An unrequested endpoint
    /// part's kept failure must not prevent an independent references read.
    pub fn endpoints(
        &self,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<ArchitectureEndpointInventory> {
        let config = self.configuration.config.as_ref();
        let core = &self.core;
        let part = &self.part;
        let assignment =
            crate::rules::AppAssignment::of(config, part.apps.clone(), part.layers.clone());
        let parsed = EvidenceResponse::architecture_arguments("endpoints", &serde_json::json!({}))?;
        let extraction = core.interfaces()?;
        let mut endpoint_header = EvidenceResponse::endpoint_payload(
            &parsed,
            config,
            core,
            &assignment,
            extraction,
            check,
        )?;
        let rows = endpoint_header
            .as_object_mut()
            .and_then(|header| header.remove("endpoints"))
            .and_then(|rows| rows.as_array().cloned())
            .context("store_unavailable: endpoint inventory absent")?;
        ensure!(
            extraction.calls.len() == extraction.matched.len(),
            "store_unavailable: endpoint matches absent"
        );
        let mut endpoints: Vec<_> = rows
            .into_iter()
            .enumerate()
            .map(|(ordinal, value)| ArchitectureEndpoint {
                ordinal,
                value,
                handler: extraction
                    .routes
                    .get(ordinal)
                    .map(|route| serde_json::json!(route.handler)),
                sites: Vec::new(),
            })
            .collect();
        let mut unmatched = extraction.routes.len();
        for (index, call) in extraction.calls.iter().enumerate() {
            check()?;
            let (ordinal, confidence) = match extraction.matched[index] {
                Some(found) => (found.route, found.confidence),
                None => {
                    let ordinal = unmatched;
                    unmatched += 1;
                    (ordinal, crate::interfaces::Confidence::Unresolved)
                }
            };
            let caller = call.caller.as_ref().map(|caller| serde_json::json!(caller));
            let value = serde_json::json!({
                "path": call.document.path, "lines": call.lines, "confidence": confidence,
                "caller": caller.as_ref().map(|caller| serde_json::json!({
                    "name": caller["name"], "stableLookupKey": caller["stableLookupKey"]
                })),
                "app": assignment.file(&call.document.path).map(|index| &part.apps[index].name),
            });
            endpoints
                .get_mut(ordinal)
                .context("store_unavailable: endpoint ordinal absent")?
                .sites
                .push(ArchitectureEndpointSite {
                    document: call.document.clone(),
                    caller,
                    value,
                });
        }
        Ok(ArchitectureEndpointInventory {
            header: endpoint_header,
            items: endpoints,
        })
    }

    pub(crate) fn building(pin: IndexPin, config: Option<&crate::rules::Config>) -> anyhow::Error {
        crate::architecture_core::ArchitectureBuilding {
            pin,
            progress: None,
            rules: crate::architecture_core::CoreRules::Exactly(
                config.map(|config| config.content_hash.as_str()),
            )
            .into(),
            proposal: None,
            since: None,
            mappings: None,
        }
        .into()
    }

    pub fn pin(&self) -> IndexPin {
        self.core.pin
    }
    pub fn configuration(&self) -> &ArchitectureConfiguration {
        &self.configuration
    }
    pub fn apps(&self) -> &serde_json::Value {
        &self.apps
    }
    pub fn layers(&self) -> &[ArchitectureLayer] {
        &self.layers
    }
    pub fn memberships(&self) -> &[ArchitectureMembership] {
        &self.memberships
    }

    pub(crate) fn prepared_metrics(&self) -> Option<crate::metrics_read::PreparedMetrics<'_>> {
        self.core
            .metrics_if_computed()
            .map(|documents| crate::metrics_read::PreparedMetrics {
                pin: self.core.pin,
                documents,
            })
    }

    /// The stable lookup keys a crate-relative Rust module path could spell through the
    /// published core's proved module tree (#1671).
    pub(crate) fn rust_module_path_keys(
        &self,
        path: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<BTreeMap<String, BTreeSet<String>>> {
        self.core.rust_crates().module_path_keys(path, check)
    }

    /// The declarations the derived keys of a Rust module path name through `pub use`
    /// re-exports (#1712), by document and syntax ID, the alias declarations they stand
    /// for, and whether one of those re-exports is past the resolver's chain bound.
    pub(crate) fn rust_reexported(
        &self,
        keys: &BTreeMap<String, BTreeSet<String>>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<crate::references::RustReexports> {
        self.core.rust_reexports(keys, check)
    }

    /// The keys the derived keys of a Rust module path reach through one hop of `pub use`
    /// glob re-exports (#1717), by document path, and whether a glob is past the resolver's
    /// chain bound.
    pub(crate) fn rust_glob_step(
        &self,
        keys: &BTreeMap<String, BTreeSet<String>>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<crate::references::RustGlobStep> {
        self.core.rust_glob_step(keys, check)
    }

    /// Complete outgoing M∩S and incoming S→M projections. Exact native source membership
    /// is supplied by the admitted reader; it never changes the destination map.
    pub fn references(
        &self,
        sources: &BTreeSet<String>,
        members: &BTreeSet<String>,
        sample_limit: usize,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<(serde_json::Value, serde_json::Value)> {
        let selected = sources.intersection(members).cloned().collect();
        let features = self
            .configuration
            .config
            .as_ref()
            .map_or(&[][..], crate::rules::Config::test_features);
        let out = self
            .core
            .references_for_files(&selected, features, sample_limit, check)?
            .data;
        let incoming = self
            .core
            .incoming_references(sources, members, features, sample_limit, check)?
            .data;
        let file_mode = |mut data: serde_json::Value| {
            data["groupBy"] = serde_json::json!("file");
            data
        };
        Ok((file_mode(out), file_mode(incoming)))
    }

    /// Explore reference and observed-user sections may opt in; rule and endpoint
    /// projections still use only the core's shared structural/bound-native relation.
    ///
    /// `documents` holds what both directions loaded, for the owner lookup keys of the rows that
    /// are shown (#2183).
    pub(crate) fn display_references(
        &self,
        response: &EvidenceResponse,
        sources: &BTreeSet<String>,
        members: &BTreeSet<String>,
        sample_limit: usize,
        documents: &mut crate::references::DisplayDocuments,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<(serde_json::Value, serde_json::Value)> {
        let selected = sources.intersection(members).cloned().collect();
        let out =
            self.display_direction(response, &selected, None, sample_limit, documents, check)?;
        let incoming = self.display_direction(
            response,
            sources,
            Some(members),
            sample_limit,
            documents,
            check,
        )?;
        documents.finish();
        Ok((out, incoming))
    }

    /// Only the inbound half of [`Self::display_references`]: an observed-users section
    /// needs no outbound read (#1743).
    pub fn display_users(
        &self,
        response: &EvidenceResponse,
        sources: &BTreeSet<String>,
        members: &BTreeSet<String>,
        sample_limit: usize,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let documents = &mut crate::references::DisplayDocuments::new(false);
        self.display_direction(
            response,
            sources,
            Some(members),
            sample_limit,
            documents,
            check,
        )
    }

    fn display_direction(
        &self,
        response: &EvidenceResponse,
        files: &BTreeSet<String>,
        destinations: Option<&BTreeSet<String>>,
        sample_limit: usize,
        documents: &mut crate::references::DisplayDocuments,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let selection = crate::references::DisplaySelection {
            paths: &[],
            prefix: None,
            files: Some(files),
            destinations,
            test_features: self.configuration.test_features(),
            sample_limit,
            checkout_partial_files: true,
            completeness: true,
        };
        let mut data = self
            .core
            .display_references(response, &selection, documents, check)?
            .data;
        data["groupBy"] = serde_json::json!("file");
        Ok(data)
    }

    /// #1783: [`structure_references`] over this attempt's core.
    pub(crate) fn structure_references(
        &self,
        response: &EvidenceResponse,
        files: &BTreeSet<String>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        structure_references(&self.core, response, &self.configuration, files, check)
    }

    /// The authoritative checker, with exact source selection and whole-checkout
    /// assignment/resource ownership. Callers page instances separately from support rows.
    pub fn rules(
        &self,
        sources: &BTreeSet<String>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let config = self
            .configuration
            .config
            .as_ref()
            .context("rules_not_found")?;
        let references =
            self.core
                .references_for_files(sources, config.test_features(), 1, check)?;
        Ok(config
            .evaluate_architecture_files(
                self.core.rules(config)?,
                &references,
                self.core.rules_interfaces(config)?,
                sources,
                check,
            )?
            .data)
    }

    /// The prepared checkout check, using this attempt's admitted response,
    /// captured configuration and published core. Unlike target checks, path globs go
    /// directly to the checker and no per-file governance is computed.
    pub fn workspace_rules(
        &self,
        response: &EvidenceResponse,
        arguments: &serde_json::Value,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let config = self
            .configuration
            .config
            .as_ref()
            .context("rules_not_found")?;
        let parsed = EvidenceResponse::architecture_arguments("check", arguments)?;
        response.architecture_response_at(
            "check",
            arguments,
            &parsed,
            Some(config),
            &self.core,
            check,
        )
    }

    /// A complete target-selected check relation, for example an endpoint's actual
    /// resource/destination rows. Selection precedes counters, sampling and paging;
    /// the checker still sees the full captured ownership and destination map.
    pub fn rules_matching(
        &self,
        sources: &BTreeSet<String>,
        select: &mut impl FnMut(&serde_json::Value) -> bool,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let mut data = self.rules(sources, check)?;
        for field in ["instances", "testOnly"] {
            let rows = data[field]
                .as_array_mut()
                .context("store_unavailable: rule relation absent")?;
            let complete = std::mem::take(rows);
            for row in complete {
                check()?;
                if select(&row) {
                    rows.push(row);
                }
            }
        }
        let assignment = crate::rules::AppAssignment::of(
            self.configuration.config.as_ref(),
            self.part.apps.clone(),
            self.part.layers.clone(),
        );
        assignment.check_relation_counts(&mut data, check)?;
        Ok(data)
    }

    /// #1783: the check of `sources` with the rows `trellis rules check` keeps for the app at
    /// `app`: its #784 bucket, which can attribute an instance by its destination, and the
    /// unassigned files in it. Counts stay the whole check's.
    pub fn rules_in_app(
        &self,
        sources: &BTreeSet<String>,
        app: usize,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let mut data = self.rules(sources, check)?;
        let assignment = crate::rules::AppAssignment::of(
            self.configuration.config.as_ref(),
            self.part.apps.clone(),
            self.part.layers.clone(),
        );
        EvidenceResponse::check_rows_in(&mut data, &assignment, &BTreeSet::from([app]), check)?;
        Ok(data)
    }

    /// #1705: one rule instance explained as `trellis rules explain` explains it, from this
    /// attempt's captured rules file and published core. `arguments` are explain's (`rule`,
    /// `target`, `destination`, `limit`); nothing reloads the file or asks for a core.
    pub fn explain(
        &self,
        arguments: &serde_json::Value,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let config = self
            .configuration
            .config
            .as_ref()
            .context("rules_not_found")?;
        let parsed = EvidenceResponse::architecture_arguments("explain", arguments)?;
        EvidenceResponse::architecture_response_with(
            "explain",
            arguments,
            &parsed,
            Some(config),
            &self.core,
            config.test_features(),
            None,
            check,
        )
    }

    /// #1903: [`Self::explain`] with `groupBy:"declaration"`: `arguments` may also hold
    /// `offset`, which counts groups. The groups name declarations of the target's document,
    /// which `response` reads at this attempt's pin.
    pub fn explain_groups(
        &self,
        response: &EvidenceResponse,
        arguments: &serde_json::Value,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let config = self
            .configuration
            .config
            .as_ref()
            .context("rules_not_found")?;
        let parsed = EvidenceResponse::architecture_arguments("explain", arguments)?;
        response.architecture_response_at(
            "explain",
            arguments,
            &parsed,
            Some(config),
            &self.core,
            check,
        )
    }

    /// Full per-file GovernanceData under this capture, without the public tool's path cap.
    /// A caller passes only included native files, so excluded files are not read.
    pub fn governance(
        &self,
        response: &EvidenceResponse,
        paths: &[String],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<ArchitectureGovernance> {
        ensure!(
            response.selected_pin(None)? == self.pin(),
            "store_unavailable: architecture admission mismatch"
        );
        let mut header = response.rules_for_configuration(&self.configuration, paths, check)?;
        let rows = header["paths"]
            .as_array_mut()
            .map(std::mem::take)
            .context("store_unavailable: governance paths absent")?;
        Ok(ArchitectureGovernance {
            header,
            paths: rows,
        })
    }
}

/// Loading the rules of a revision: storage supplies the revision's manifests.
impl Store {
    /// The checkout's rules bundle (#1569, slice 4), its nested apps decided against the
    /// published head, read in a response of its own. `None` without a root rules file.
    pub(crate) fn rules_bundle(&self) -> Result<Option<crate::rules::Config>> {
        self.rules_bundle_at(None)
    }

    /// The rules bundle of revision `pin` (the head for `None`), read in a response of its
    /// own (#1569).
    pub(crate) fn rules_bundle_at(
        &self,
        pin: Option<IndexPin>,
    ) -> Result<Option<crate::rules::Config>> {
        crate::rules::load_bundle(Path::new(self.workspace_root()), || {
            let response = self.evidence_response_daemon_local()?;
            let manifests = response.cargo_manifests_at(pin, &mut || Ok(()))?;
            response.finish(manifests)
        })
    }
}

impl EvidenceResponse {
    /// The rules bundle a read of revision `pin` (the head for `None`) evaluates under
    /// (#1569): its nested apps are decided against that revision's retained `Cargo.toml`
    /// files, so a read of an older revision sees the nested apps it had.
    pub(crate) fn rules_bundle_at(
        &self,
        pin: Option<IndexPin>,
    ) -> Result<Option<crate::rules::Config>> {
        crate::rules::load_bundle(Path::new(self.store.workspace_root()), || {
            self.cargo_manifests_at(pin, &mut || Ok(()))
        })
    }

    /// The rules the Architecture owner builds revision `pin` (the head for `None`) under
    /// (#1569), and whether they did not load: the bundle; else, lenient per file, the root
    /// file alone when only a nested file fails, so a core keeps the root file's mappings;
    /// else none.
    pub(crate) fn owner_rules_at(
        &self,
        pin: Option<IndexPin>,
    ) -> (Option<crate::rules::Config>, bool) {
        crate::rules::load_owner(Path::new(self.store.workspace_root()), || {
            self.cargo_manifests_at(pin, &mut || Ok(()))
        })
    }

    /// The bundle at `pin` for a reference read, lenient per file (#1569): the bundle when
    /// every file loads; when only a nested file fails, the root file alone, from the same
    /// capture; `None` when the root file is missing or does not load.
    pub(crate) fn rules_lenient_at(&self, pin: Option<IndexPin>) -> Option<crate::rules::Config> {
        crate::rules::load_lenient(Path::new(self.store.workspace_root()), || {
            self.cargo_manifests_at(pin, &mut || Ok(()))
        })
    }

    /// Strict architecture/governance capture or the existing native-only lenient policy.
    /// Even captured absence is reused; consumers never load it again.
    pub fn capture_architecture_configuration(
        &self,
        strict: bool,
    ) -> Result<ArchitectureConfiguration> {
        let pin = self.selected_pin(None)?;
        // #1569, slice 4: a lenient read keeps the root file when only a nested file does
        // not load, from the same capture; nothing of a nested file serves a references read
        // yet.
        let config = if strict {
            self.rules_bundle_at(Some(pin))?
        } else {
            self.rules_lenient_at(Some(pin))
        };
        Ok(ArchitectureConfiguration { pin, config })
    }

    /// Whether `literal` names an app or a layer of this admission under `configuration`,
    /// judged without the core (#2134). `documents` are the admitted revision's.
    pub(crate) fn names_app_or_layer(
        &self,
        configuration: &ArchitectureConfiguration,
        documents: &[crate::native_records::DocumentKey],
        literal: &str,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        let manifests = self.manifests_at(Some(configuration.pin), &|_| true, check)?;
        let documents = documents
            .iter()
            .map(|document| document.path.as_str())
            .collect();
        crate::rules::names_app_or_layer(
            configuration.config(),
            &manifests,
            &documents,
            literal,
            check,
        )
    }

    /// Core-free governance over an already captured configuration. Composite readers
    /// select included files before calling; neither path count nor result is paged here.
    pub fn rules_for_configuration(
        &self,
        configuration: &ArchitectureConfiguration,
        paths: &[String],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<serde_json::Value> {
        ensure!(
            self.selected_pin(None)? == configuration.pin,
            "store_unavailable: architecture admission mismatch"
        );
        let config = configuration.config.as_ref().context("rules_not_found")?;
        self.governance_at(config, paths, check)
    }

    /// The checked arguments of one architecture operation.
    pub(crate) fn architecture_arguments(
        kind: &str,
        arguments: &serde_json::Value,
    ) -> Result<ArchitectureArguments> {
        ensure!(
            matches!(
                kind,
                "references" | "check" | "explain" | "prompt" | "endpoints" | "apps" | "diff"
            ),
            "invalid_request"
        );
        let pin_field = |field: &str| {
            arguments
                .get(field)
                .map(|value| {
                    serde_json::from_value::<IndexPin>(value.clone())
                        .map_err(|_| anyhow::anyhow!("invalid_request: {field}"))
                })
                .transpose()
        };
        let pin = pin_field("expectedBasis")?;
        // #1373: a diff compares the pinned revision with `base`, which it requires, unless
        // (#1459) its base is another worktree's head, named by `baseWorkspace`.
        let base = match kind {
            "diff" if arguments.get("baseWorkspace").is_some() => {
                ensure!(arguments.get("base").is_none(), "invalid_request: base");
                None
            }
            // #1376 part 2: a proposed change's base is the admitted head.
            "diff"
                if arguments.get("patch").is_some() || arguments.get("patchBase64").is_some() =>
            {
                ensure!(arguments.get("base").is_none(), "invalid_request: base");
                None
            }
            "diff" => Some(pin_field("base")?.context("invalid_request: base")?),
            _ => None,
        };
        let paths: Vec<String> = arguments
            .get("paths")
            .map(|value| {
                serde_json::from_value(value.clone())
                    .map_err(|_| anyhow::anyhow!("invalid_request: paths"))
            })
            .transpose()?
            .unwrap_or_default();
        ensure!(
            paths
                .iter()
                .all(|path| crate::references::valid_path_glob(path)),
            "invalid_request: paths"
        );
        let sample_limit = arguments
            .get("limit")
            .map(|value| {
                value
                    .as_u64()
                    .filter(|limit| (1..=50).contains(limit))
                    .map(|limit| limit as usize)
                    .ok_or_else(|| anyhow::anyhow!("invalid_request: limit"))
            })
            .transpose()?
            .unwrap_or(5);
        // #837: a references read may keep only the sources under a directory, and group
        // by app, which needs each file's app.
        let references = kind == "references";
        let prefix = match arguments.get("prefix").filter(|_| references) {
            None => None,
            Some(value) => Some(
                value
                    .as_str()
                    .and_then(crate::references::directory_prefix)
                    .context("invalid_request: prefix")?
                    .to_owned(),
            ),
        };
        let endpoints = kind == "endpoints";
        let apps = (references
            && arguments.get("groupBy").and_then(|by| by.as_str()) == Some("package"))
            || endpoints
            || kind == "apps";
        // #851: an app name or manifest path, and the endpoint a read keeps.
        let text = |field: &str, kinds: &[&str]| -> Result<Option<String>> {
            match arguments.get(field).filter(|_| kinds.contains(&kind)) {
                None => Ok(None),
                Some(value) => value
                    .as_str()
                    .filter(|text| !text.is_empty() && text.len() <= 4096)
                    .map(|text| Some(text.to_owned()))
                    .with_context(|| format!("invalid_request: {field}")),
            }
        };
        Ok(ArchitectureArguments {
            pin,
            base,
            paths,
            prefix,
            apps,
            app: text("app", &["references", "check", "endpoints", "apps"])?,
            method: text("method", &["endpoints"])?,
            path_template: text("pathTemplate", &["endpoints"])?,
            sample_limit,
        })
    }

    /// `rules_for` (#1376): what the reviewed rules say of each of `arguments.paths` (1 to 20
    /// distinct file paths, which need not exist), from the live rules file and the paths
    /// alone. The admitted head gives only the answer's basis and each indexed path's stored
    /// language and role, so it needs no architecture core and never answers `building`.
    pub(crate) fn rules_for(
        &self,
        arguments: &serde_json::Value,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<serde_json::Value> {
        let paths: Vec<String> = arguments
            .get("paths")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .filter(|paths: &Vec<String>| {
                (1..=crate::rules::RULES_FOR_PATHS).contains(&paths.len())
                    && paths
                        .iter()
                        .all(|path| crate::rules::valid_rules_for_path(path))
                    && paths.iter().collect::<BTreeSet<_>>().len() == paths.len()
            })
            .context("invalid_request: paths")?;
        check()?;
        let config = self.rules_bundle_at(None)?.context("rules_not_found")?;
        self.governance_at(&config, &paths, check)
    }

    fn governance_at(
        &self,
        config: &crate::rules::Config,
        paths: &[String],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<serde_json::Value> {
        ensure!(
            paths
                .iter()
                .all(|path| crate::rules::valid_rules_for_path(path)),
            "invalid_request: paths"
        );
        check()?;
        let (pin, stored) = self.rules_for_files(paths)?;
        // #1569: which nested Cargo workspaces are apps, from the head's manifests alone.
        let manifests = self.head_manifests(&mut *check)?;
        let facts: Vec<crate::rules::PathFacts> = paths
            .iter()
            .cloned()
            .zip(stored)
            .map(|(path, stored)| crate::rules::PathFacts { path, stored })
            .collect();
        let mut payload = crate::rules::rules_for(config, &facts, &manifests, check)?;
        payload["indexGeneration"] = serde_json::json!(pin.index_generation.to_string());
        payload["indexRevision"] = serde_json::json!(pin.index_revision);
        Ok(payload)
    }

    /// Materialize one captured-source architecture view in this admitted snapshot.
    pub fn architecture_response(
        &self,
        kind: &str,
        arguments: &serde_json::Value,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let parsed = Self::architecture_arguments(kind, arguments)?;
        check()?;
        let config = self.architecture_config(kind, &parsed)?;
        let selected = self.selected(parsed.pin)?;
        let core = self.architecture_core_at(
            selected.pin,
            config.as_ref(),
            false,
            &mut *check,
            &|_: ArchitectureProgress| {},
        )?;
        self.architecture_response_at(kind, arguments, &parsed, config.as_ref(), &core, check)
    }

    /// The rules this operation reads; a check or explanation fails without them. References
    /// read them only to group by app (#837), and work without them.
    pub(crate) fn architecture_config(
        &self,
        kind: &str,
        parsed: &ArchitectureArguments,
    ) -> Result<Option<crate::rules::Config>> {
        // #1569: the nested apps are those of the revision the operation reads.
        let config = if kind == "references" && !parsed.apps() {
            None
        } else {
            self.rules_bundle_at(parsed.pin())?
        };
        if matches!(kind, "check" | "explain" | "diff") && config.is_none() {
            anyhow::bail!("rules_not_found");
        }
        Ok(config)
    }

    /// A rules diff (#1373): the production instances of `base` and `head`, two cores of the
    /// same rules file, each evaluated as `rules check` evaluates it, then compared. Each
    /// side's bundle decides its nested apps from its own revision (#1569): `configs` is the
    /// base's, then the head's.
    pub(crate) fn rules_diff_at<'a>(
        &'a self,
        parsed: &ArchitectureArguments,
        configs: (&'a crate::rules::Config, &'a crate::rules::Config),
        base: &'a ArchitectureCore,
        head: &'a ArchitectureCore,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let current = self.selected_pin(None)?;
        let side = |config, core: &'a ArchitectureCore| DiffInput {
            response: self,
            config,
            core,
            workspace: None,
            explain: core.pin == current,
        };
        Self::rules_diff_of(parsed, side(configs.0, base), side(configs.1, head), check)
    }

    /// The arguments a rules diff evaluates the side at `pin` with: `parsed`'s, at that pin,
    /// with the diff's evidence bound.
    fn rules_diff_side(parsed: &ArchitectureArguments, pin: IndexPin) -> ArchitectureArguments {
        let mut side = parsed.clone();
        side.pin = Some(pin);
        side.base = None;
        side.sample_limit = crate::rules::DIFF_EVIDENCE;
        side
    }

    /// Whether a diff side evaluates the whole checkout with nothing but the rules file, the
    /// evaluation a core keeps (#1536).
    fn rules_diff_whole(side: &ArchitectureArguments) -> bool {
        side.paths.is_empty() && side.prefix.is_none() && side.app.is_none() && !side.apps
    }

    /// The whole checkout's `rules check` of `core` under `config` for a rules diff side, as
    /// [`Self::architecture_response_at`] evaluates it. It reads no index (#1536).
    fn rules_diff_check_at(
        side: &ArchitectureArguments,
        config: &crate::rules::Config,
        core: &ArchitectureCore,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        debug_assert!(Self::rules_diff_whole(side));
        Self::architecture_response_with(
            "check",
            &serde_json::Value::Null,
            side,
            Some(config),
            core,
            config.test_features(),
            None,
            check,
        )
    }

    /// A rules diff of two sides, each evaluated as `rules check` evaluates it in its own
    /// read, under its own rules file, then compared. Across two worktrees (#1459) each side
    /// is its worktree's read.
    pub(crate) fn rules_diff_of(
        parsed: &ArchitectureArguments,
        base: DiffInput<'_>,
        head: DiffInput<'_>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        // #1273: a scoped diff reports the changes of its sources, but a resource's co-owners
        // may lie outside them; each side's guards come from its checkout-wide check. Only a
        // resource rule on either side needs that: any other scoped diff is evaluated exactly
        // as before, its sources only (acceptance 7).
        let scoped = (!parsed.paths.is_empty() || parsed.app.is_some())
            && (base.config.has_resource_rules() || head.config.has_resource_rules());
        let mut evaluated = Vec::with_capacity(2);
        let mut wide = Vec::with_capacity(2);
        for input in [&base, &head] {
            let side = Self::rules_diff_side(parsed, input.core.pin);
            // #1536: the whole checkout's evaluation is the core's, kept with it. The owner
            // kept it with its app assignment when it built the core.
            if Self::rules_diff_whole(&side) {
                evaluated.push(input.core.diff_check(
                    &input.config.content_hash,
                    &mut *check,
                    |check| {
                        let checked =
                            Self::rules_diff_check_at(&side, input.config, input.core, check)?;
                        crate::rules::DiffFacts::of(&checked, check)
                    },
                )?);
                continue;
            }
            let mut evaluate = |side: &ArchitectureArguments| {
                input.response.architecture_response_at(
                    "check",
                    &serde_json::Value::Null,
                    side,
                    Some(input.config),
                    input.core,
                    &mut *check,
                )
            };
            let checked = evaluate(&side)?;
            let mut side = side;
            if scoped {
                side.paths = Vec::new();
                side.app = None;
                #[cfg(test)]
                WIDE_DIFF_CHECKS.with(|count| count.set(count.get() + 1));
                wide.push(evaluate(&side)?);
            }
            evaluated.push(Arc::new(crate::rules::DiffFacts::of(
                &checked,
                &mut *check,
            )?));
        }
        let [before, after] = <[Arc<crate::rules::DiffFacts>; 2]>::try_from(evaluated)
            .map_err(|_| anyhow::anyhow!("rules diff evaluates two revisions"))?;
        // #1908: only a diff across two worktrees pairs declarations by their places.
        let (mut before_places, mut after_places) = (Vec::new(), Vec::new());
        if base.workspace.is_some() {
            before_places = base.core.rules(base.config)?.places(&mut *check)?;
            after_places = head.core.rules(head.config)?.places(&mut *check)?;
        }
        crate::rules::diff_facts(
            crate::rules::FactsSide {
                facts: &before,
                places: &before_places,
                standing: base.core.semantic_standing(),
                workspace: base.workspace,
                guards: wide.first(),
                explain: base.explain,
            },
            crate::rules::FactsSide {
                facts: &after,
                places: &after_places,
                standing: head.core.semantic_standing(),
                workspace: head.workspace,
                guards: wide.get(1),
                explain: head.explain,
            },
            check,
        )
    }

    /// The test features a read's reference sites follow (#988): those of the rules file the
    /// read loaded, else of the checkout's file, which a plain references read does not load.
    fn test_features(&self, config: Option<&crate::rules::Config>) -> Vec<String> {
        match config {
            Some(config) => config.test_features().to_vec(),
            None => crate::rules::load_test_features(Path::new(self.store.workspace_root())),
        }
    }

    /// The import specifier mappings a read resolves through (#1131): those of the rules file
    /// it loaded, else the checkout's file's, read leniently; a missing or invalid file maps
    /// nothing.
    pub(crate) fn specifiers(
        &self,
        config: Option<&crate::rules::Config>,
    ) -> Vec<crate::architecture_inputs::SpecifierMapping> {
        match config {
            Some(config) => config.specifiers().to_vec(),
            None => crate::rules::load_specifiers(Path::new(self.store.workspace_root())),
        }
    }

    /// One architecture operation over a computed core.
    pub(crate) fn architecture_response_at(
        &self,
        kind: &str,
        arguments: &serde_json::Value,
        parsed: &ArchitectureArguments,
        config: Option<&crate::rules::Config>,
        core: &ArchitectureCore,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        if kind == "endpoints" {
            return Self::endpoints_at(parsed, config, core, check);
        }
        let test_features = self.test_features(config);
        if kind == "explain" && arguments["groupBy"] == "declaration" {
            let config = config.expect("checked rules presence");
            let target = &arguments["target"];
            let path = target["path"].as_str();
            let refs = core.references_in(parsed, None, &test_features, path, check)?;
            let base = core.rules(config)?;
            // Only a native module row has reference sites to group. The target must
            // actually name that module before the request may read its document.
            let doc = match path.filter(|_| refs.modules.iter().any(|m| m["identity"] == *target)) {
                Some(path) => self.explanation_document(core.pin, path, check)?,
                None => None,
            };
            let mut grouping =
                crate::rules::ExplanationGroups::new(arguments, doc.as_ref(), base.work_limit());
            let evaluated = crate::rules::evaluate_prepared_with_groups(
                config,
                base,
                &refs,
                core.rules_interfaces(config)?,
                &parsed.paths,
                Some(&mut grouping),
                check,
            )?;
            let mut payload = grouping.explain(
                evaluated.data,
                arguments.get("limit").map(|_| parsed.sample_limit),
                check,
            )?;
            Self::stamp_revision(&mut payload, core.pin);
            check()?;
            return Ok(payload);
        }
        Self::architecture_response_with(
            kind,
            arguments,
            parsed,
            config,
            core,
            &test_features,
            (kind == "references").then_some(self),
            check,
        )
    }

    /// [`Self::architecture_response_at`] with the read's test features, apart from endpoints
    /// and a grouped explanation's replay. Only the optional reference display reads the index.
    #[allow(clippy::too_many_arguments)]
    fn architecture_response_with(
        kind: &str,
        arguments: &serde_json::Value,
        parsed: &ArchitectureArguments,
        config: Option<&crate::rules::Config>,
        core: &ArchitectureCore,
        test_features: &[String],
        display: Option<&Self>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        // #851: an `app` filter assigns files as an unfiltered check does.
        let assigned = match &parsed.app {
            Some(app) => {
                let (assignment, part) = Self::app_assignment_at(config, core, check)?;
                let named = assignment.named(app)?;
                Some((assignment, part, named))
            }
            None => None,
        };
        let app_files = match (&assigned, kind) {
            (Some((assignment, part, named)), "references") => {
                Some(Self::app_files(assignment, part, named, check)?)
            }
            _ => None,
        };
        let references = if let Some(response) = display {
            core.display_references(
                response,
                &crate::references::DisplaySelection {
                    paths: &parsed.paths,
                    prefix: parsed.prefix.as_deref(),
                    files: app_files.as_ref(),
                    destinations: None,
                    test_features,
                    sample_limit: parsed.sample_limit,
                    checkout_partial_files: false,
                    completeness: false,
                },
                &mut crate::references::DisplayDocuments::new(false),
                check,
            )?
        } else {
            core.references_in(parsed, app_files.as_ref(), test_features, None, check)?
        };
        let apps = if kind == "prompt" {
            Some(crate::rules::prompt_apps(
                config,
                core.app_candidates()?,
                check,
            )?)
        } else {
            None
        };
        // #837: app groups follow the whole checkout's evaluation, so they fail exactly when
        // an unfiltered `trellis rules check` does, whatever sources the read selects.
        let path_apps = match (parsed.apps, config) {
            (false, _) => None,
            // #1562: the kept assignment, or its kept failure, as the `app` filter takes it.
            (true, Some(config)) => {
                let part = match &assigned {
                    Some((_, part, _)) => part.clone(),
                    None => Self::app_assignment_at(Some(config), core, check)?.1,
                };
                let layers = part
                    .layers
                    .iter()
                    .map(|(path, layer)| (path.as_str(), layer.as_deref()))
                    .collect();
                Some(crate::rules::path_apps(
                    Some(config),
                    &part.apps,
                    &layers,
                    &references,
                    check,
                )?)
            }
            (true, None) => Some(crate::rules::path_apps(
                None,
                &crate::rules::unruled_apps(core.app_candidates()?, check)?,
                &Default::default(),
                &references,
                check,
            )?),
        };
        let mut evaluate =
            |config: &crate::rules::Config,
             references: &crate::references::Projection,
             check: &mut (dyn FnMut() -> Result<()> + Send)| {
                let mut check = || check();
                Ok(crate::rules::evaluate_prepared(
                    config,
                    core.rules(config)?,
                    references,
                    core.rules_interfaces(config)?,
                    &parsed.paths,
                    &mut check,
                )?
                .data)
            };
        let mut payload = Self::architecture_payload(
            kind,
            arguments,
            config,
            references,
            core.pin,
            &mut evaluate,
            check,
        )?;
        if let Some(apps) = apps {
            payload["apps"] = serde_json::Value::Array(apps);
        }
        if let Some(path_apps) = path_apps {
            payload[crate::rules::PATH_APPS] = path_apps;
        }
        if kind == "check"
            && let Some((assignment, _, named)) = &assigned
        {
            Self::check_rows_in(&mut payload, assignment, named, check)?;
        }
        Ok(payload)
    }

    /// #851: each file's app at a core, from the same whole-checkout evaluation an unfiltered
    /// `trellis rules check` runs, and that evaluation's modules. Without a rules file every
    /// detected manifest is an app and files go by root.
    ///
    /// #1562: the core keeps the outcome, a failure the revision and rules file repeat
    /// included. The owner computes it before it publishes a core, so a read of a published
    /// core takes it and never projects the whole checkout inside its own deadline. A core
    /// built for one read computes it at first use, at 5 samples as ever: only the owner also
    /// keeps a rules diff's evaluation ([`Self::owner_app_assignment_at`]).
    pub(crate) fn app_assignment_at<'c>(
        config: Option<&'c crate::rules::Config>,
        core: &ArchitectureCore,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<(
        crate::rules::AppAssignment<'c>,
        Arc<architecture_core::AppPart>,
    )> {
        Self::app_assignment_kept(config, core, false, check)
    }

    /// [`Self::app_assignment_at`] for the Architecture owner before it publishes `core`
    /// (#1536): a computed assignment also keeps the core's rules diff evaluation, at the
    /// owner's cost and never inside a read's deadline.
    pub(crate) fn owner_app_assignment_at<'c>(
        config: Option<&'c crate::rules::Config>,
        core: &ArchitectureCore,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<(
        crate::rules::AppAssignment<'c>,
        Arc<architecture_core::AppPart>,
    )> {
        Self::app_assignment_kept(config, core, true, check)
    }

    /// The kept assignment, or one computed and kept; `diff` also keeps the rules diff's
    /// evaluation when it computes.
    fn app_assignment_kept<'c>(
        config: Option<&'c crate::rules::Config>,
        core: &ArchitectureCore,
        diff: bool,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<(
        crate::rules::AppAssignment<'c>,
        Arc<architecture_core::AppPart>,
    )> {
        let part = match core.app_part(config) {
            Some(part) => part?,
            None => match if diff {
                Self::app_part_at(config, core, check)
            } else {
                Self::app_part_bounded(config, core, 5, check).map(|(part, _)| part)
            } {
                Ok(part) => {
                    let part = Arc::new(part);
                    core.remember_app_part(config, Ok(part.clone()));
                    part
                }
                Err(error) => {
                    if keeps_app_failure(&error) {
                        core.remember_app_part(
                            config,
                            Err(architecture_core::CoreFailure::of(&error)),
                        );
                    }
                    return Err(error);
                }
            },
        };
        let assignment =
            crate::rules::AppAssignment::of(config, part.apps.clone(), part.layers.clone());
        Ok((assignment, part))
    }

    /// The whole checkout's projection and evaluation behind [`Self::owner_app_assignment_at`].
    /// Under a rules file that evaluation is also the core's `rules check` for a rules diff
    /// (#1536): it first runs at the diff's evidence bound, and the core keeps what a diff reads of its
    /// check payload, so a diff evaluates neither side the owner built. The bound changes the
    /// samples only, never a file's layer, app or module, but it charges more work: when that
    /// evaluation fails on its own, a work bound or the payload's data, the assignment is the
    /// one at its own bound of 5 samples, exactly as before, and nothing is kept for a diff,
    /// which then evaluates as before. A failure of the caller's `check` (a stop, a yield to a
    /// publication, a deadline) is never a fallback: it is returned unchanged.
    fn app_part_at(
        config: Option<&crate::rules::Config>,
        core: &ArchitectureCore,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<architecture_core::AppPart> {
        if let Some(config) = config {
            let mut stopped = false;
            let mut tracked = || {
                let outcome = check();
                stopped |= outcome.is_err();
                outcome
            };
            let bounded = Self::app_part_bounded(
                Some(config),
                core,
                crate::rules::DIFF_EVIDENCE,
                &mut tracked,
            )
            .and_then(|(part, payload)| {
                // Digested as a diff reads it: the payload itself is not kept.
                let payload = payload.context("rules check payload absent")?;
                let facts = crate::rules::DiffFacts::of(&payload, &mut tracked);
                Ok((part, facts))
            });
            match bounded {
                Err(error) if stopped => return Err(error),
                Ok((_, Err(error))) if stopped => return Err(error),
                Ok((part, facts)) => {
                    // A digest of data a diff cannot read keeps nothing: the diff evaluates.
                    if let Ok(facts) = facts {
                        core.keep_diff_check(&config.content_hash, facts);
                    }
                    return Ok(part);
                }
                Err(_) => {}
            }
        }
        Self::app_part_bounded(config, core, 5, check).map(|(part, _)| part)
    }

    /// [`Self::app_part_at`] with `limit` samples per edge, and under a rules file the
    /// evaluation's check payload.
    fn app_part_bounded(
        config: Option<&crate::rules::Config>,
        core: &ArchitectureCore,
        limit: usize,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<(architecture_core::AppPart, Option<serde_json::Value>)> {
        let test_features = config.map_or(&[][..], crate::rules::Config::test_features);
        let whole = core.references(&[], test_features, limit, check)?;
        let (apps, layers, payload) = match config {
            Some(config) => {
                let base = core.rules(config)?;
                let evaluated = crate::rules::evaluate_prepared(
                    config,
                    base,
                    &whole,
                    core.rules_interfaces(config)?,
                    &[],
                    check,
                )?;
                let layers = evaluated
                    .layers
                    .iter()
                    .map(|(path, layer)| ((*path).to_owned(), layer.map(str::to_owned)))
                    .collect();
                let mut payload = evaluated.data;
                Self::stamp_revision(&mut payload, core.pin);
                (base.apps().to_vec(), layers, Some(payload))
            }
            None => (
                crate::rules::unruled_apps(core.app_candidates()?, check)?,
                BTreeMap::new(),
                None,
            ),
        };
        let mut modules = Vec::with_capacity(whole.modules.len());
        for module in &whole.modules {
            check()?;
            let identity = &module["identity"];
            let path = identity["path"]
                .as_str()
                .context("store_unavailable: module path absent")?;
            let language = identity["language"]
                .as_str()
                .context("store_unavailable: module language")?;
            modules.push((path.to_owned(), language.to_owned()));
        }
        Ok((
            architecture_core::AppPart {
                apps,
                layers,
                modules,
            },
            payload,
        ))
    }

    /// The module paths of `part` whose app is one of `named` (#851).
    pub(crate) fn app_files(
        assignment: &crate::rules::AppAssignment<'_>,
        part: &architecture_core::AppPart,
        named: &BTreeSet<usize>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<BTreeSet<String>> {
        let mut files = BTreeSet::new();
        for (path, _) in &part.modules {
            check()?;
            if assignment
                .file(path)
                .is_some_and(|app| named.contains(&app))
            {
                files.insert(path.clone());
            }
        }
        Ok(files)
    }

    /// #851: the effective app inventory for a workspace target, each app with its
    /// languages and file count, and the files in no app. A file in an authored hidden layer
    /// counts but adds no language (#909).
    pub(crate) fn app_inventory(
        assignment: &crate::rules::AppAssignment<'_>,
        part: &architecture_core::AppPart,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<serde_json::Value> {
        let apps = assignment.apps();
        let mut files = vec![(0usize, BTreeSet::new()); apps.len()];
        let mut no_app = 0usize;
        for (path, language) in &part.modules {
            check()?;
            match assignment.file(path) {
                Some(app) => {
                    files[app].0 += 1;
                    if assignment.counts_language(path) {
                        files[app].1.insert(language.clone());
                    }
                }
                None => no_app += 1,
            }
        }
        let items: Vec<_> = apps
            .iter()
            .zip(files)
            .map(|(app, (count, languages))| {
                serde_json::json!({
                    "name": app.name, "source": app.source, "kind": app.kind,
                    "manifest": app.manifest, "roots": app.roots, "entries": app.entries,
                    "languages": crate::semantic_records::LANGUAGE_ORDER
                        .iter()
                        .filter(|language| languages.contains(**language))
                        .collect::<Vec<_>>(),
                    "fileCount": count,
                })
            })
            .collect();
        Ok(serde_json::json!({"state": "ready", "items": items, "noApp": {"fileCount": no_app}}))
    }

    /// #851: a check's rows in the `named` apps. Instances and test-only rows are kept when
    /// they count under one of them (`apps[].counts`), unassigned native files when they lie
    /// in one; external packages, which are in no app, leave `unassigned`. Counts stay whole.
    fn check_rows_in(
        payload: &mut serde_json::Value,
        assignment: &crate::rules::AppAssignment<'_>,
        named: &BTreeSet<usize>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        // Each kept row is one checked lookup in the assignment's shared index (#1569).
        let mut keep = |rows: &mut Vec<serde_json::Value>,
                        app: &dyn Fn(&serde_json::Value) -> Option<usize>|
         -> Result<()> {
            let mut kept = Vec::with_capacity(rows.len());
            for row in std::mem::take(rows) {
                check()?;
                if app(&row).is_some_and(|app| named.contains(&app)) {
                    kept.push(row);
                }
            }
            *rows = kept;
            Ok(())
        };
        for field in ["instances", "testOnly"] {
            let rows = payload[field]
                .as_array_mut()
                .context("store_unavailable: rule instances absent")?;
            keep(rows, &|row| assignment.bucket(row))?;
        }
        let unassigned = payload["unassigned"]
            .as_array_mut()
            .context("store_unavailable: unassigned catalog absent")?;
        keep(unassigned, &|identity| {
            identity["path"]
                .as_str()
                .and_then(|path| assignment.file(path))
        })?;
        check()
    }

    /// #851: one endpoints answer at a core, every row before paging.
    fn endpoints_at(
        parsed: &ArchitectureArguments,
        config: Option<&crate::rules::Config>,
        core: &ArchitectureCore,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        // Whether a core extracts depends on its rules file's authored apps, so its extraction
        // answers only the file it was built for, or no file (#851). The owner never hands a
        // read another file's core; a core of another file here is refused, never projected.
        ensure!(
            core.rules_hash() == config.map(|config| config.content_hash.as_str()),
            "store_unavailable: architecture core of another rules file"
        );
        let extraction = core.interfaces()?;
        let (assignment, _) = Self::app_assignment_at(config, core, check)?;
        Self::endpoint_payload(parsed, config, core, &assignment, extraction, check)
    }

    fn endpoint_payload(
        parsed: &ArchitectureArguments,
        config: Option<&crate::rules::Config>,
        core: &ArchitectureCore,
        assignment: &crate::rules::AppAssignment<'_>,
        extraction: &crate::interfaces::Extraction,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let named = parsed
            .app
            .as_deref()
            .map(|app| assignment.named(app))
            .transpose()?;
        let extracted = architecture_core::interfaces_extracted(config, core.app_candidates()?);
        let rows = crate::interfaces::endpoints(
            extraction,
            assignment,
            &crate::interfaces::EndpointQuery {
                apps: named.as_ref(),
                method: parsed.method.as_deref(),
                path_template: parsed.path_template.as_deref(),
            },
            check,
        )?;
        let mut limitations = vec![ENDPOINTS_LIMITATION];
        if !extracted {
            limitations.push(ENDPOINTS_NOT_EXTRACTED);
        }
        check()?;
        Ok(serde_json::json!({
            "evidence": "structural",
            "extracted": extracted,
            "limitations": limitations,
            "endpoints": rows,
            "indexGeneration": core.pin.index_generation.to_string(),
            "indexRevision": core.pin.index_revision,
        }))
    }

    /// One path-scoped operation computed from its own scope, under the budgets of that
    /// scope. For a revision too large for a core.
    pub(crate) fn architecture_response_scoped(
        &self,
        kind: &str,
        arguments: &serde_json::Value,
        parsed: &ArchitectureArguments,
        config: Option<&crate::rules::Config>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let mut snapshot = self
            .architecture_snapshot(parsed.pin, check)
            .map_err(|error| self.store.report_index_failure(error))?;
        // #1131: the scope resolves through the same mappings as a whole-revision core.
        snapshot.specifiers = self.specifiers(config);
        // #851: an `app` filter assigns every document of the snapshot.
        let assigned = match &parsed.app {
            Some(app) => {
                let candidates = crate::rules::app_candidates(&snapshot, check)?;
                let paths: Vec<&str> = snapshot
                    .documents
                    .iter()
                    .map(|document| document.key.path.as_str())
                    .collect();
                let assignment = match config {
                    Some(config) => {
                        let base = crate::rules::prepare(config, &snapshot, &mut *check)?;
                        crate::rules::AppAssignment::for_paths(
                            config,
                            base.apps().to_vec(),
                            &paths,
                            check,
                        )?
                    }
                    None => crate::rules::AppAssignment::new(
                        None,
                        crate::rules::unruled_apps(&candidates, check)?,
                        &BTreeMap::new(),
                    ),
                };
                let named = assignment.named(app)?;
                let files: BTreeSet<String> = paths
                    .iter()
                    .filter(|path| {
                        assignment
                            .file(path)
                            .is_some_and(|app| named.contains(&app))
                    })
                    .map(|path| (*path).to_owned())
                    .collect();
                Some((assignment, named, files))
            }
            None => None,
        };
        let grouped = kind == "explain" && arguments["groupBy"] == "declaration";
        let target = &arguments["target"];
        let group_path = grouped.then(|| target["path"].as_str()).flatten();
        let files = assigned
            .as_ref()
            .filter(|_| kind == "references")
            .map(|(_, _, files)| files);
        let test_features = self.test_features(config);
        let display = crate::references::DisplaySelection {
            paths: &parsed.paths,
            prefix: parsed.prefix.as_deref(),
            files,
            destinations: None,
            test_features: &test_features,
            sample_limit: parsed.sample_limit,
            checkout_partial_files: false,
            completeness: false,
        };
        let rows = if kind == "references" {
            let keep = display.source_filter(check)?;
            self.architecture_producer_references(
                snapshot.pin,
                display.reference_paths(),
                keep,
                check,
            )?
        } else {
            Vec::new()
        };
        let native_projection = |check: &mut _| {
            crate::rules::project_for_rules_with_groups(
                &config.into_iter().collect::<Vec<_>>(),
                &snapshot,
                &parsed.paths,
                parsed.prefix.as_deref(),
                files,
                &test_features,
                parsed.sample_limit,
                group_path,
                check,
            )
        };
        let native_for_apps = if parsed.apps && config.is_some() && !rows.is_empty() {
            Some(native_projection(check)?)
        } else {
            None
        };
        let references = if rows.is_empty() {
            native_projection(check)?
        } else {
            crate::references::project_display(&snapshot, &display, rows, check)?
        };
        if grouped {
            let config = config.expect("checked rules presence");
            let doc =
                group_path.and_then(|path| snapshot.documents.iter().find(|d| d.key.path == path));
            let limit = crate::references::work::rules_limit(
                snapshot.documents.len(),
                crate::references::work::snapshot_bytes(&snapshot, check)?,
            );
            let mut grouping = crate::rules::ExplanationGroups::new(arguments, doc, limit);
            let evaluated = crate::rules::evaluate_with_groups(
                config,
                &snapshot,
                &references,
                &parsed.paths,
                &mut grouping,
                check,
            )?;
            let mut payload = grouping.explain(
                evaluated,
                arguments.get("limit").map(|_| parsed.sample_limit),
                check,
            )?;
            Self::stamp_revision(&mut payload, snapshot.pin);
            check()?;
            return Ok(payload);
        }
        let apps = if kind == "prompt" {
            let candidates = crate::rules::app_candidates(&snapshot, check)?;
            Some(crate::rules::prompt_apps(config, &candidates, check)?)
        } else {
            None
        };
        // #837: as in `architecture_response_at`, check's whole-checkout validity. Layer
        // assignment covers every module of the projection, whatever its sources.
        let path_apps = match (parsed.apps, config) {
            (false, _) => None,
            (true, Some(config)) => {
                let base = crate::rules::prepare(config, &snapshot, &mut *check)?;
                let native = native_for_apps.as_ref().unwrap_or(&references);
                let interfaces =
                    crate::rules::extract_interfaces(config, &base, &snapshot, native, check)?;
                let evaluated = crate::rules::evaluate_prepared(
                    config,
                    &base,
                    native,
                    interfaces.as_ref(),
                    &[],
                    check,
                )?;
                Some(crate::rules::path_apps(
                    Some(config),
                    base.apps(),
                    &evaluated.layers,
                    &references,
                    check,
                )?)
            }
            (true, None) => {
                let candidates = crate::rules::app_candidates(&snapshot, check)?;
                Some(crate::rules::path_apps(
                    None,
                    &crate::rules::unruled_apps(&candidates, check)?,
                    &Default::default(),
                    &references,
                    check,
                )?)
            }
        };
        let mut evaluate =
            |config: &crate::rules::Config,
             references: &crate::references::Projection,
             check: &mut (dyn FnMut() -> Result<()> + Send)| {
                let mut check = || check();
                crate::rules::evaluate(config, &snapshot, references, &parsed.paths, &mut check)
            };
        let mut payload = Self::architecture_payload(
            kind,
            arguments,
            config,
            references,
            snapshot.pin,
            &mut evaluate,
            check,
        )?;
        if let Some(apps) = apps {
            payload["apps"] = serde_json::Value::Array(apps);
        }
        if let Some(path_apps) = path_apps {
            payload[crate::rules::PATH_APPS] = path_apps;
        }
        if kind == "check"
            && let Some((assignment, named, _)) = &assigned
        {
            Self::check_rows_in(&mut payload, assignment, named, check)?;
        }
        Ok(payload)
    }

    /// One operation's answer from its references and its way of evaluating the rules.
    fn architecture_payload(
        kind: &str,
        arguments: &serde_json::Value,
        config: Option<&crate::rules::Config>,
        references: crate::references::Projection,
        pin: IndexPin,
        evaluate: &mut EvaluateRules<'_>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let mut payload = match kind {
            "references" => references.data,
            "prompt" => serde_json::json!({
                // #1569: a checkout with only nested apps' own files has no root file to show.
                "rulesText": config.and_then(crate::rules::Config::root_text),
                "rulesFile": config
                    .filter(|config| config.root_text().is_some())
                    .map(crate::rules::descriptor),
                "references": references.data,
            }),
            "check" | "explain" => {
                let config = config.expect("checked rules presence");
                let result = evaluate(config, &references, &mut *check)?;
                if kind == "explain" {
                    crate::rules::explain(
                        result,
                        arguments["rule"]
                            .as_str()
                            .context("invalid_request: rule")?,
                        arguments.get("target").context("invalid_request: target")?,
                        arguments.get("destination"),
                        check,
                    )?
                } else {
                    result
                }
            }
            _ => unreachable!(),
        };
        Self::stamp_revision(&mut payload, pin);
        check()?;
        Ok(payload)
    }

    /// The revision an architecture payload answers.
    fn stamp_revision(payload: &mut serde_json::Value, pin: IndexPin) {
        payload["indexGeneration"] = serde_json::json!(pin.index_generation.to_string());
        payload["indexRevision"] = serde_json::json!(pin.index_revision);
    }

    /// Browser-only layer summary, references and metrics from this admitted read.
    pub fn architecture_view(
        &self,
        options: &MetricsOptions,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        options.validate()?;
        check()?;
        let config = self.rules_bundle_at(options.pin)?;
        let view = self.architecture_view_head(options, config.as_ref())?;
        let pin = match &view {
            ArchitectureView::Ready { pin, .. } => *pin,
            ArchitectureView::Done(payload) => {
                check()?;
                return Ok(payload.clone());
            }
        };
        let core = self.architecture_core_at(
            pin,
            config.as_ref(),
            true,
            &mut *check,
            &|_: ArchitectureProgress| {},
        )?;
        let summary = self.architecture_view_at(
            options,
            view,
            config.as_ref().expect("ready config"),
            &core,
            check,
        )?;
        Ok(summary.as_ref().clone())
    }

    /// The summary's revision and rules state. Only a ready summary needs a core.
    pub(crate) fn architecture_view_head(
        &self,
        options: &MetricsOptions,
        config: Option<&crate::rules::Config>,
    ) -> Result<ArchitectureView> {
        let selected = self.selected(options.pin)?;
        let layers = config.map(crate::rules::view_layers).unwrap_or_default();
        let payload = serde_json::json!({
            "indexGeneration": selected.pin.index_generation.to_string(),
            "indexRevision": selected.pin.index_revision,
            // #1267: under `unassigned = "forbid"` a file with no layers still has deviations,
            // so the summary is evaluated as `rules check` is.
            "state": match config {
                None => "missing_rules",
                Some(config) if layers.is_empty() && !config.forbids_unassigned() => "no_layers",
                Some(_) => "ready",
            },
            "rulesFile": config.map(crate::rules::descriptor),
            "exceptionCount": config.map(crate::rules::Config::exception_count),
            "aggregate": options.aggregate, "metricsVersion": "metrics:v1",
            "role": options.role, "workbench": options.workbench, "evidenceTier": "syntax", "semanticComplete": false,
            "layers": layers, "modules": [], "edges": [], "references": null, "rules": null,
            "apps": [], "noApp": null, "interfaces": []
        });
        Ok(if payload["state"] == "ready" {
            ArchitectureView::Ready {
                pin: selected.pin,
                payload,
            }
        } else {
            ArchitectureView::Done(payload)
        })
    }

    /// The summary at a computed core. A core serves each role and aggregate once.
    pub(crate) fn architecture_view_at(
        &self,
        options: &MetricsOptions,
        view: ArchitectureView,
        config: &crate::rules::Config,
        core: &ArchitectureCore,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Arc<serde_json::Value>> {
        let key = (
            options.role.clone(),
            options.aggregate.clone(),
            options.workbench,
        );
        if let Some(summary) = core.summary(&key) {
            return Ok(summary);
        }
        let ArchitectureView::Ready { mut payload, .. } = view else {
            anyhow::bail!("store_unavailable: architecture summary state");
        };
        let references = core.references(&[], config.test_features(), 5, check)?;
        let evaluated = crate::rules::evaluate_prepared(
            config,
            core.rules(config)?,
            &references,
            core.rules_interfaces(config)?,
            &[],
            check,
        )?;
        payload["evidenceTier"] = references.data["evidenceTier"].clone();
        payload["partialFiles"] = references.data["partialFiles"].clone();
        let references_coverage = &references.coverage;
        let rules = evaluated.data;
        let assignments = evaluated.layers;
        let base = core.rules(config)?;
        let scope = crate::rules::AppScope::new(config, base.apps());
        let no_app_counts = rules["noApp"]["counts"].clone();
        let app_rules = rules["apps"]
            .as_array()
            .context("store_unavailable: per-app counts")?;
        ensure!(
            app_rules.len() == base.apps().len(),
            "store_unavailable: per-app counts"
        );
        let metrics = self.metrics_at_with_config(
            &MetricsOptions {
                pin: Some(core.pin),
                role: options.role.clone(),
                workbench: options.workbench,
                aggregate: options.aggregate.clone(),
                ..MetricsOptions::default()
            },
            Some(config),
            true,
            Some(crate::metrics_read::PreparedMetrics {
                pin: core.pin,
                documents: core.metrics()?,
            }),
            check,
        )?;
        let files: BTreeMap<_, _> = metrics
            .files
            .iter()
            .map(|file| {
                (
                    (
                        file.source_set_id.as_str(),
                        file.language.as_str(),
                        file.path.as_str(),
                    ),
                    file,
                )
            })
            .collect();
        let mut modules = Vec::new();
        let mut app_files = vec![(0usize, 0usize, BTreeSet::new()); base.apps().len()];
        let mut unassigned_files = 0usize;
        for module in &references.modules {
            check()?;
            let target = &module["identity"];
            let key = (
                target["sourceSetId"]
                    .as_str()
                    .context("store_unavailable: module source set")?,
                target["language"]
                    .as_str()
                    .context("store_unavailable: module language")?,
                target["path"]
                    .as_str()
                    .context("store_unavailable: module path")?,
            );
            let file = files
                .get(&key)
                .context("store_unavailable: architecture metrics join")?;
            let mut row = module.clone();
            row["layer"] = serde_json::json!(
                assignments
                    .get(key.2)
                    .context("store_unavailable: architecture layer assignment absent")?
            );
            let layer = assignments.get(key.2).copied().flatten();
            let app = scope.file(key.2, layer);
            row["app"] = serde_json::json!(app.and_then(|index| scope.name(index)));
            match app {
                Some(index) => {
                    let entry = &mut app_files[index];
                    entry.0 += 1;
                    entry.1 += usize::from(layer.is_none());
                    // #909: hidden tooling, test-harness and fixture layers add no language.
                    if !layer.is_some_and(|layer| crate::rules::hidden_layer(config, layer)) {
                        entry.2.insert(key.1);
                    }
                }
                None => unassigned_files += usize::from(layer.is_none()),
            }
            row["physicalLines"] = serde_json::json!(file.physical_lines);
            row["declarationCount"] = serde_json::json!(file.declaration_count);
            row["roleCounts"] = serde_json::json!(file.role_counts);
            row["metrics"] = file.metrics.clone();
            if let Some(reason) = file.excluded_reason {
                row["excludedReason"] = serde_json::json!(reason);
            }
            modules.push(row);
        }
        // Keep policy and exception contributions separate even on the same pair. An edge's
        // pairs and their sampled sites are paged by the details route's `edge` kind (#917).
        type SummaryKey = (String, String, String, String, bool, Option<String>);
        let mut summaries: BTreeMap<SummaryKey, serde_json::Value> = BTreeMap::new();
        crate::architecture_details::edge_pairs(
            &references.data,
            &rules,
            Some(&scope),
            &mut *check,
            |role, edge, pair| {
                let summary = summaries
                    .entry((
                        edge.source.into(),
                        edge.destination.into(),
                        role.into(),
                        edge.status.into(),
                        edge.excepted,
                        edge.reason.map(str::to_owned),
                    ))
                    .or_insert_with(|| {
                        serde_json::json!({
                            "key": edge.key(role),
                            "sourceLayer": edge.source, "destinationLayer": edge.destination,
                            "role": role, "status": edge.status, "excepted": edge.excepted,
                            "exceptionReason": edge.reason, "count": 0, "semanticSites": 0
                        })
                    });
                summary["count"] = serde_json::json!(
                    summary["count"].as_u64().unwrap_or(0)
                        + pair["count"]
                            .as_u64()
                            .context("store_unavailable: reference count")?
                );
                summary["semanticSites"] = serde_json::json!(
                    summary["semanticSites"].as_u64().unwrap_or(0)
                        + pair["semanticSites"]
                            .as_u64()
                            .context("store_unavailable: reference semantic count")?
                );
                Ok(())
            },
        )?;
        // Undrawn detail (sites, pairs, instances) is served by paged detail reads (#448).
        let (mut references, mut rules) = crate::architecture_details::summary(
            &references.data,
            &rules,
            &crate::architecture_details::Layers::new(&assignments, &rules),
        )?;
        // Exact site coverage per source layer and role, so drawn counts can be read as
        // lower bounds next to their arrows (#449). One row per (layer, role).
        let mut coverage: BTreeMap<(Option<&str>, bool), crate::references::SiteCoverage> =
            BTreeMap::new();
        for ((path, test), counted) in references_coverage {
            check()?;
            let layer = assignments.get(path.as_str()).copied().flatten();
            let row = coverage.entry((layer, *test)).or_default();
            row.sites += counted.sites;
            row.mapped += counted.mapped;
            row.unresolved += counted.unresolved;
            row.semantic += counted.semantic;
        }
        let coverage_row = |row: &crate::references::SiteCoverage| {
            serde_json::json!({
                "sites": row.sites, "mappedSites": row.mapped, "unresolvedSites": row.unresolved,
                "semanticSites": row.semantic
            })
        };
        // Each arrow carries its evidence tier and its source layer's coverage: its count is
        // exact (`complete`) only when no site of that layer and role stayed unresolved (#523).
        for summary in summaries.values_mut() {
            check()?;
            let test = summary["role"] == "test";
            let row = coverage
                .get(&(summary["sourceLayer"].as_str(), test))
                .copied()
                .unwrap_or_default();
            let count = summary["count"].as_u64().unwrap_or(0);
            let semantic = summary["semanticSites"].as_u64().unwrap_or(0);
            summary["evidenceTier"] = serde_json::json!(match semantic {
                0 => "syntax",
                n if n == count => "semantic",
                _ => "mixed",
            });
            let mut covered = coverage_row(&row);
            covered["complete"] = serde_json::json!(row.unresolved == 0);
            summary["coverage"] = covered;
        }
        references["coverage"] = serde_json::json!(
            coverage
                .into_iter()
                .map(|((layer, test), row)| {
                    let mut value = coverage_row(&row);
                    value["layer"] = serde_json::json!(layer);
                    value["role"] = serde_json::json!(if test { "test" } else { "production" });
                    value
                })
                .collect::<Vec<_>>()
        );
        let apps: Vec<_> = base
            .apps()
            .iter()
            .zip(app_rules)
            .zip(&app_files)
            .map(|((app, counted), (file_count, unassigned, languages))| {
                serde_json::json!({
                    "name": app.name, "kind": app.kind, "manifest": app.manifest,
                    "roots": app.roots, "entries": app.entries,
                    "languages": crate::semantic_records::LANGUAGE_ORDER
                        .iter()
                        .filter(|language| languages.contains(**language))
                        .collect::<Vec<_>>(),
                    "fileCount": file_count, "source": app.source,
                    "counts": counted["counts"], "unassignedFileCount": unassigned
                })
            })
            .collect();
        let no_app = serde_json::json!({
            "counts": no_app_counts, "unassignedFileCount": unassigned_files
        });
        let interfaces =
            crate::interfaces::project(core.interfaces()?, &scope, &assignments, check)?.summary();
        drop(assignments);
        for value in [&mut references, &mut rules] {
            value["indexGeneration"] = serde_json::json!(core.pin.index_generation.to_string());
            value["indexRevision"] = serde_json::json!(core.pin.index_revision);
        }
        payload["modules"] = serde_json::json!(modules);
        payload["edges"] = serde_json::json!(summaries.into_values().collect::<Vec<_>>());
        payload["references"] = references;
        payload["rules"] = rules;
        payload["apps"] = serde_json::json!(apps);
        payload["noApp"] = no_app;
        payload["interfaces"] = serde_json::json!(interfaces);
        check()?;
        Ok(core.remember_summary(key, payload))
    }

    /// One bounded page of Architecture detail at the summary's pin and rules hash.
    /// A different rules file fails `rules_conflict`; a stale pin fails like the summary.
    pub fn architecture_details(
        &self,
        query: &crate::architecture_details::Query,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        check()?;
        let config = self.architecture_details_config(query)?;
        let core = self.architecture_core_at(
            query.pin,
            Some(&config),
            false,
            &mut *check,
            &|_: ArchitectureProgress| {},
        )?;
        self.architecture_details_at(query, &config, &core, check)
    }

    /// The rules file a detail read pins, or `rules_conflict`.
    pub(crate) fn architecture_details_config(
        &self,
        query: &crate::architecture_details::Query,
    ) -> Result<crate::rules::Config> {
        let config = self
            .rules_bundle_at(Some(query.pin))?
            .context("rules_conflict: rules file missing")?;
        ensure!(
            config.content_hash == query.rules_hash,
            "rules_conflict: rules changed since the summary"
        );
        self.selected(Some(query.pin))?;
        Ok(config)
    }

    /// One bounded detail page at a computed core.
    pub(crate) fn architecture_details_at(
        &self,
        query: &crate::architecture_details::Query,
        config: &crate::rules::Config,
        core: &ArchitectureCore,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<serde_json::Value> {
        let references = core.references(&[], config.test_features(), 5, check)?;
        let evaluated = crate::rules::evaluate_prepared(
            config,
            core.rules(config)?,
            &references,
            core.rules_interfaces(config)?,
            &[],
            check,
        )?;
        let layers =
            crate::architecture_details::Layers::new(&evaluated.layers, &evaluated.data).with_apps(
                crate::rules::AppScope::new(config, core.rules(config)?.apps()),
            );
        let interfaces = if query.kind == crate::architecture_details::Kind::Interfaces {
            Some(crate::interfaces::project(
                core.interfaces()?,
                &crate::rules::AppScope::new(config, core.rules(config)?.apps()),
                &evaluated.layers,
                check,
            )?)
        } else {
            None
        };
        let page = crate::architecture_details::page(
            query,
            &references.data,
            &evaluated.data,
            &layers,
            interfaces.as_ref(),
            check,
        )?;
        check()?;
        Ok(page)
    }

    /// Browser rule authoring validates the entire proposal against one admitted
    /// snapshot. Nothing here publishes or changes index state.
    pub(crate) fn validate_rules_edit(
        &self,
        pin: IndexPin,
        base: &crate::rules::Config,
        proposed: &crate::rules::Config,
        request: &crate::rules_edit::Request,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<()> {
        let snapshot = self
            .architecture_snapshot(Some(pin), check)
            .map_err(|error| self.store.report_index_failure(error))?;
        let references = crate::rules::project_for_rules(
            &[base, proposed],
            &snapshot,
            &[],
            None,
            None,
            base.test_features(),
            5,
            check,
        )?;
        let evaluated =
            crate::rules::evaluate_with_layers(base, &snapshot, &references, &[], check)?;
        crate::rules_edit::validate_selection(request, &evaluated.data, &evaluated.layers, check)?;
        crate::rules::evaluate(proposed, &snapshot, &references, &[], check)?;
        Ok(())
    }

    pub(crate) fn rules_edit_inventory(&self, pin: IndexPin) -> Result<serde_json::Value> {
        self.selected(Some(pin))?;
        // Edits write the root file: with only nested apps' own files there is none to edit.
        let config = self
            .rules_bundle_at(Some(pin))?
            .filter(|config| config.root_text().is_some())
            .context("not_found: rules file missing")?;
        crate::rules_edit::inventory(&config, pin)
    }
}

#[cfg(test)]
#[path = "architecture_read_apps_tests.rs"]
mod apps_tests;

#[cfg(test)]
thread_local! {
    /// Test hook (#1273): how many checkout-wide checks scoped rules diffs evaluated on this
    /// thread.
    static WIDE_DIFF_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[path = "architecture_read_diff_tests.rs"]
mod diff_tests;

#[cfg(all(test, feature = "test-support"))]
#[test]
fn producer_reference_display_does_not_change_shared_architecture_inputs() {
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;
    let fixture = ReferenceFixture::new();
    let response = fixture.store.evidence_response().unwrap();
    let arguments = serde_json::json!({"expectedBasis": fixture.pin});
    let mut check = || Ok(());
    let configuration = response.capture_architecture_configuration(false).unwrap();
    let core = Arc::new(
        response
            .architecture_core_at(fixture.pin, None, false, &mut check, &|_| {})
            .unwrap(),
    );
    let context = ArchitectureContext::from_published(configuration, core, &mut check).unwrap();
    let files = BTreeSet::from([fixture.caller.document.path.clone()]);
    let shared = context.references(&files, &files, 5, &mut check).unwrap();
    let display = context
        .display_references(
            &response,
            &files,
            &files,
            5,
            &mut crate::references::DisplayDocuments::new(false),
            &mut check,
        )
        .unwrap();
    let sites = |value: &serde_json::Value| {
        value["production"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|edge| edge["sites"].as_array().unwrap())
            .filter(|site| site["relationKind"] == "reference" && site["derivedFrom"].is_object())
            .cloned()
            .collect::<Vec<_>>()
    };
    assert!(sites(&shared.0).is_empty());
    let rows = sites(&display.0);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows, sites(&display.1));
    assert_eq!(rows[0]["target"]["syntaxId"], fixture.target.syntax_id);
    assert!(rows[0]["callId"].is_null());
    assert!(rows[0]["provenanceId"].is_string());
    assert!(rows[0].get("origin").is_none());
    for field in [
        "unresolved",
        "externalPackages",
        "partialFiles",
        "semanticDocumentStatus",
    ] {
        assert_eq!(display.0[field], shared.0[field], "{field}");
    }
    assert_eq!(
        context.references(&files, &files, 5, &mut check).unwrap(),
        shared
    );
    let selected = response
        .architecture_response("references", &arguments, &mut check)
        .unwrap();
    assert_eq!(sites(&selected), rows);
    let prompt = response
        .architecture_response("prompt", &arguments, &mut check)
        .unwrap();
    assert!(sites(&prompt["references"]).is_empty());
    let parsed = EvidenceResponse::architecture_arguments("references", &arguments).unwrap();
    let scoped = response
        .architecture_response_scoped("references", &arguments, &parsed, None, &mut check)
        .unwrap();
    assert_eq!(sites(&scoped), rows);
}

#[cfg(all(test, feature = "test-support"))]
#[test]
fn display_reads_visit_only_the_selected_producer_reference_rows() {
    // #1743: Explore's file and observed-user display reads select their sources and
    // destinations in SQL, so a read for documents no producer reference touches visits none.
    use crate::store::mcp_read::{
        producer_reference_tests::ReferenceFixture, take_producer_reference_work,
    };
    let fixture = ReferenceFixture::split();
    let read = fixture.store.evidence_response().unwrap();
    let configuration = read.capture_architecture_configuration(false).unwrap();
    let core = Arc::new(
        read.architecture_core_at(fixture.pin, None, false, &mut || Ok(()), &|_| {})
            .unwrap(),
    );
    let context = ArchitectureContext::from_published(configuration, core, &mut || Ok(())).unwrap();
    let caller = fixture.caller.document.path.clone();
    let target = fixture.target.document.path.clone();
    let unrelated = "extra.js".to_owned();
    let sources = BTreeSet::from([caller.clone(), target.clone(), unrelated.clone()]);
    take_producer_reference_work();
    let whole = read
        .architecture_producer_references(fixture.pin, Default::default(), |_, _| true, &mut || {
            Ok(())
        })
        .unwrap();
    assert_eq!(whole.len(), 1);
    assert_eq!(take_producer_reference_work().0, 1);

    let members = BTreeSet::from([unrelated]);
    let (out, incoming) = context
        .display_references(
            &read,
            &sources,
            &members,
            5,
            &mut crate::references::DisplayDocuments::new(false),
            &mut || Ok(()),
        )
        .unwrap();
    assert!(out["production"].as_array().unwrap().is_empty());
    assert!(incoming["production"].as_array().unwrap().is_empty());
    assert_eq!(
        take_producer_reference_work().0,
        0,
        "no row reaches extra.js"
    );

    // The target's observed users still find the caller's reference: one row, read once.
    let members = BTreeSet::from([target.clone()]);
    let users = context
        .display_users(&read, &sources, &members, 5, &mut || Ok(()))
        .unwrap();
    let [edge] = users["production"].as_array().unwrap().as_slice() else {
        panic!("the producer reference must reach the target's users");
    };
    assert_eq!(edge["source"]["path"], caller);
    assert_eq!(edge["kindCounts"]["reference"], 1);
    assert_eq!(take_producer_reference_work().0, 1);
    let (_, incoming) = context
        .display_references(
            &read,
            &sources,
            &members,
            5,
            &mut crate::references::DisplayDocuments::new(false),
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(incoming, users);
    // Outbound reads only the target's own document, where no reference starts.
    assert_eq!(take_producer_reference_work().0, 1);
}

#[cfg(all(test, feature = "test-support"))]
#[test]
fn producer_reference_suppression_work_does_not_grow_with_native_references() {
    // #1743: the equivalent-native-reference check finds its candidate by span. It once
    // scanned every native reference of the source version for each producer row.
    use crate::store::mcp_read::{
        producer_reference_tests::ReferenceFixture, take_producer_reference_work,
    };
    let work = |fixture: &ReferenceFixture| {
        let read = fixture.store.evidence_response().unwrap();
        take_producer_reference_work();
        let rows = read
            .architecture_producer_references(
                fixture.pin,
                Default::default(),
                |_, _| true,
                &mut || Ok(()),
            )
            .unwrap();
        let native: i64 = read
            .db
            .query_row(
                "SELECT count(*) FROM native_version_references r
                 JOIN revision_documents d ON d.vid=r.vid AND d.path=?1",
                [&fixture.caller.document.path],
                |row| row.get(0),
            )
            .unwrap();
        (rows.len(), native, take_producer_reference_work())
    };
    let (rows, small_native, (visited, small_steps)) = work(&ReferenceFixture::new());
    let filler = format!(
        "const X: u8 = 0;\npub const FILLER: [u8; 4000] = [{}];\n",
        vec!["X"; 4000].join(", ")
    );
    let (large_rows, large_native, (large_visited, large_steps)) =
        work(&ReferenceFixture::with_source_suffix(&filler));
    assert!(rows > 0);
    assert_eq!((large_rows, large_visited), (rows, visited));
    assert!(
        large_native >= small_native + 4000,
        "{small_native} -> {large_native} native references"
    );
    assert!(
        large_steps < small_steps + 2_000,
        "{small_steps} -> {large_steps} VM steps for {rows} rows"
    );
}

#[cfg(all(test, feature = "test-support"))]
#[test]
fn producer_only_incoming_source_does_not_add_legacy_external_packages() {
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;
    let fixture = ReferenceFixture::split();
    let read = fixture.store.evidence_response().unwrap();
    let configuration = read.capture_architecture_configuration(false).unwrap();
    let core = Arc::new(
        read.architecture_core_at(fixture.pin, None, false, &mut || Ok(()), &|_| {})
            .unwrap(),
    );
    let context = ArchitectureContext::from_published(configuration, core, &mut || Ok(())).unwrap();
    let sources = BTreeSet::from([fixture.caller.document.path.clone()]);
    let members = BTreeSet::from([fixture.target.document.path.clone()]);
    let (_, legacy) = context
        .references(&sources, &members, 5, &mut || Ok(()))
        .unwrap();
    let (_, display) = context
        .display_references(
            &read,
            &sources,
            &members,
            5,
            &mut crate::references::DisplayDocuments::new(false),
            &mut || Ok(()),
        )
        .unwrap();
    let (outbound, _) = context
        .references(&sources, &sources, 5, &mut || Ok(()))
        .unwrap();
    assert!(!outbound["externalPackages"].as_array().unwrap().is_empty());
    assert!(legacy["production"].as_array().unwrap().is_empty());
    let [edge] = display["production"].as_array().unwrap().as_slice() else {
        panic!("the producer reference must admit this source into incoming display");
    };
    assert_eq!(edge["source"]["path"], fixture.caller.document.path);
    assert_eq!(edge["target"]["path"], fixture.target.document.path);
    assert_eq!(edge["kindCounts"]["reference"], 1);
    assert_eq!(display["externalPackages"], legacy["externalPackages"]);
}

#[cfg(all(test, feature = "test-support"))]
#[test]
fn architecture_display_preserves_competing_native_sites_and_prefers_exact_native() {
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;
    let fixture = ReferenceFixture::split();
    let read = || {
        fixture.store.evidence_response().unwrap().architecture_response(
        "references",
        &serde_json::json!({"expectedBasis": fixture.pin, "paths": [&fixture.caller.document.path]}),
        &mut || Ok(()),
    ).unwrap()
    };
    let matching = |data: &serde_json::Value| {
        data["production"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|edge| edge["sites"].as_array().unwrap())
            .filter(|site| site["target"]["document"]["path"] == fixture.target.document.path)
            .cloned()
            .collect::<Vec<_>>()
    };
    let baseline = matching(&read());
    assert_eq!(baseline.len(), 1);
    assert_eq!(baseline[0]["relationKind"], "reference");

    // Give the structural reader a native-backed type site at a nearby span. The
    // SQLite fixture exercises the display boundary, not measurement or publication.
    fixture.edit(
        "INSERT INTO native_version_references
           SELECT d.vid,zeroblob(16),f.owner_id,1000,f.start_byte-1,f.end_byte,'target','target'
           FROM semantic_producer_references f JOIN semantic_payloads p USING(payload_id)
           JOIN document_versions d ON d.id=p.version_id;
         INSERT INTO semantic_references(
             payload_id,reference_id,ordinal,owner_id,start_byte,end_byte,spelling,lookup_key,
             site,resolution,declared_kind,declared_internal_syntax_id,declared_internal_language,
             declared_internal_path,provenance_ordinal)
           SELECT payload_id,zeroblob(16),1000,owner_id,start_byte-1,end_byte,'target','target',
             'use','resolved','internal',target_id,target_language,target_path,provenance_ordinal
           FROM semantic_producer_references;
         INSERT INTO semantic_reference_roles
           SELECT payload_id,reference_id,0,'type' FROM semantic_references WHERE reference_id=zeroblob(16);",
    );
    let overlapping = matching(&read());
    assert_eq!(
        overlapping.len(),
        2,
        "native overlap must not consume the producer site"
    );
    assert!(overlapping.contains(&baseline[0]));
    let alternate = fixture.endpoint("alternate");
    fixture.edit(&format!(
        "UPDATE native_version_references SET start_byte=start_byte+1 WHERE id=zeroblob(16);
         UPDATE semantic_references SET start_byte=start_byte+1,
           declared_internal_syntax_id=x'{}' WHERE reference_id=zeroblob(16);",
        alternate.syntax_id.strip_prefix("sid:v1:").unwrap(),
    ));
    let differing = matching(&read());
    assert_eq!(differing.len(), 2);
    assert!(
        differing
            .iter()
            .all(|site| site["range"] == baseline[0]["range"])
    );
    assert!(
        differing
            .iter()
            .any(|site| site["target"]["syntaxId"] == alternate.syntax_id)
    );
    assert!(differing.contains(&baseline[0]));
    fixture.edit(
        "UPDATE semantic_references SET resolution='unresolved' WHERE reference_id=zeroblob(16);",
    );
    assert_eq!(matching(&read()), baseline);
    fixture.edit(
        "UPDATE semantic_references SET resolution='resolved',declared_internal_syntax_id=
          (SELECT target_id FROM semantic_producer_references) WHERE reference_id=zeroblob(16);",
    );
    let exact = matching(&read());
    assert_eq!(exact.len(), 1);
    assert_eq!(
        exact[0]["relationKind"], "type",
        "only the resolved native site remains"
    );
    assert_eq!(exact[0]["target"], baseline[0]["target"]);
}
