//! Rule evaluation: preparation, the policy join over references, and `explain`.
//! `RulesBase` stays in `rules.rs`.
use super::{
    Config, DocumentEvaluation, ExceptionKind, ExplanationGroups, ExternalSelector, RulesBase,
    Targets,
    apps::{AppScope, LayerMatcher, Scopes, detect_under, effective_apps, validate_apps},
    bundle::relocate,
    declarations::package_closure,
    error, glob_matches,
    parse::{descriptor, pattern},
};
use crate::references::{
    EdgeCalls, Projection, SemanticMetadata, Snapshot,
    item_path::{EdgePaths, PathSelection},
    work::{self, Work},
};
use anyhow::{Context, Result, ensure};
use globset::GlobSet;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use toml::Spanned;

fn layer_status(
    config: &Config,
    scope: &AppScope,
    source: Option<&str>,
    target: Option<&str>,
) -> (&'static str, Vec<String>) {
    let (Some(s), Some(t)) = (source, target) else {
        return ("unknown", vec!["layer_unassigned".into()]);
    };
    match layer_verdict(config, scope, s, t) {
        ("unknown", key) => ("unknown", vec![key.into()]),
        (status, _) => (status, vec![]),
    }
}

/// The `$layers` verdict of a reference from layer `s` to layer `t`, and the policy key that
/// decides it (#1376): `same_layer`, `order`, `peers`, `shared`, `shared_outbound`, `may_use`
/// or `cross_app`. Only `cross_app` is `unknown`.
pub(super) fn layer_verdict(
    config: &Config,
    scope: &AppScope,
    s: &str,
    t: &str,
) -> (&'static str, &'static str) {
    if s == t {
        return ("conforms", "same_layer");
    }
    if !scope.share(s, t) {
        // #1131: a use one app declares of another's layers is judged; any other stays
        // interface evidence. A nested app's implicit layer (#1569) shares no app.
        return match scope.declared_use(s, t) {
            Some(true) => ("conforms", "may_use"),
            Some(false) => ("deviates", "may_use"),
            None => ("unknown", "cross_app"),
        };
    }
    // Two layers that share an app are of one rules file, whose policy decides (#1569).
    let (Some(from), Some(to)) = (config.layer_of(s), config.layer_of(t)) else {
        return ("unknown", "cross_app");
    };
    let file = from.file;
    let (from, to) = (from.layer, to.layer);
    if to.order.is_none() {
        return ("conforms", "shared");
    }
    let (policy, key) = match (from.order, to.order) {
        (Some(a), Some(b)) if a < b => return ("conforms", "order"),
        (Some(a), Some(b)) if a > b => return ("deviates", "order"),
        (Some(_), Some(_)) => (file.peers.as_deref(), "peers"),
        _ => (file.shared_outbound.as_deref(), "shared_outbound"),
    };
    if policy == Some("allow") {
        ("conforms", key)
    } else {
        ("deviates", key)
    }
}
pub(super) fn portable_source_set<'a>(
    config: &Config,
    snapshot: &'a Snapshot,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Option<&'a str>> {
    // The first pair exception of the bundle, the root file's first, locates the errors.
    let files = std::iter::once((config, None)).chain(
        config
            .nested_files()
            .iter()
            .map(|file| (&file.config, Some(file.path.as_str()))),
    );
    let Some((text, path, span)) = files
        .flat_map(|(file, path)| file.exceptions.iter().map(move |e| (file, path, e)))
        .find_map(|(file, path, exception)| match &exception.kind {
            ExceptionKind::ModulePair { span, .. } => Some((&file.text, path, span)),
            ExceptionKind::Declaration(_) => None,
        })
    else {
        return Ok(None);
    };
    let located = |error: anyhow::Error| match path {
        Some(path) => relocate(path, error),
        None => error,
    };
    let mut scope = None;
    for source_set in snapshot
        .documents
        .iter()
        .map(|doc| doc.key.source_set_id.as_str())
        .chain(
            snapshot
                .manifests
                .iter()
                .map(|manifest| manifest.source_set_id.as_str()),
        )
    {
        check()?;
        ensure!(
            work.charge(1),
            "bounded_work: portable exception scope budget"
        );
        if scope.is_some_and(|current| current != source_set) {
            return Err(located(error(
                text,
                span.clone(),
                "ambiguity",
                "token",
                "portable layer exceptions require one source set across the full checkout",
            )));
        }
        scope = Some(source_set);
    }
    scope.map(Some).ok_or_else(|| {
        located(error(
            text,
            span.clone(),
            "reference",
            "token",
            "portable layer exceptions require an admitted source set",
        ))
    })
}
pub(super) fn decorate(config: &Config, source_set: Option<&str>, row: &mut Value) {
    // A pair belongs in one file (#1569), so the first matching exception of the bundle is
    // the only one.
    if let Some(e) = config.all_exceptions().find(|e| {
        row["rule"] == e.rule
            && match &e.kind {
                ExceptionKind::Declaration(target) => {
                    row["target"] == *target && row["destination"].is_null()
                }
                ExceptionKind::ModulePair {
                    source,
                    destination,
                    ..
                } => source_set.is_some_and(|scope| {
                    source.matches(&row["target"], scope)
                        && destination.matches(&row["destination"], scope)
                }),
            }
    }) {
        row["excepted"] = json!(true);
        row["exceptionReason"] = json!(e.reason);
    }
}
fn counts<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Value {
    let mut comparable = 0;
    let mut conforms = 0;
    let mut deviates = 0;
    let mut unknown = 0;
    let mut excepted = 0;
    for row in rows {
        comparable += 1;
        if row["excepted"] == true {
            excepted += 1;
        } else {
            match row["status"].as_str() {
                Some("conforms") => conforms += 1,
                Some("deviates") => deviates += 1,
                _ => unknown += 1,
            }
        }
    }
    json!({"comparable":comparable,"conforms":conforms,"deviates":deviates,"unknown":unknown,"excepted":excepted})
}

impl super::AppAssignment<'_> {
    /// Aggregate a complete selected rule relation, before sampling or paging.
    /// Checkout counters and support inventories deliberately keep their original scope.
    pub(crate) fn check_relation_counts(
        &self,
        data: &mut Value,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let instances = data["instances"]
            .as_array()
            .context("store_unavailable: rule instances absent")?;
        let production = counts(instances);
        let tests = counts(
            data["testOnly"]
                .as_array()
                .context("store_unavailable: test rule instances absent")?,
        );
        let mut apps = Vec::new();
        for index in 0..self.apps().len() {
            check()?;
            apps.push(counts(
                instances
                    .iter()
                    .filter(|row| self.bucket(row) == Some(index)),
            ));
        }
        let no_app = counts(instances.iter().filter(|row| self.bucket(row).is_none()));
        data["counts"] = production;
        data["testCounts"] = tests;
        data["noApp"]["counts"] = no_app;
        let rows = data["apps"]
            .as_array_mut()
            .context("store_unavailable: rule app counts absent")?;
        ensure!(
            rows.len() == apps.len(),
            "store_unavailable: rule app inventory mismatch"
        );
        for (row, counts) in rows.iter_mut().zip(apps) {
            row["counts"] = counts;
        }
        check()
    }
}

/// A reference site as rule evidence: a semantic site carries its binding's proof (#523).
/// Every reference site also carries its call-site `lines`, `relationKind`, `spelling`,
/// `owner`, reference `target` and `targetReason`, copied as the site has them (#785).
fn reference_evidence(module: &Value, site: &Value) -> Value {
    let (kind, provenance) = if site["mapping"] == "semantic" {
        ("semanticBinding", &site["provenanceId"])
    } else {
        ("structuralReference", &module["provenanceId"])
    };
    let mut evidence = json!({"document":{"sourceSetId":module["identity"]["sourceSetId"],"language":module["identity"]["language"],"path":module["identity"]["path"]},
        "revisionId":module["revisionId"],"range":site["range"],"kind":kind,"syntaxId":site["ownerSyntaxId"],"callId":site["callId"],"provenanceId":provenance});
    evidence["caller"] = site["caller"].clone();
    evidence["callerReason"] = site["callerReason"].clone();
    for key in [
        "lines",
        "relationKind",
        "spelling",
        "owner",
        "target",
        "targetReason",
    ] {
        evidence[key] = site[key].clone();
    }
    if site["mapping"] == "semantic" {
        for key in [
            "projection",
            "freshness",
            "historicalFreshness",
            "historicalContentHash",
            "evidenceKind",
            "derivedFrom",
            "basis",
            "historicalTargets",
            "historicalExternalTargets",
            "historicalResolution",
            "historicalDispatch",
            "historicalJoin",
            "semanticBoundary",
        ] {
            if let Some(value) = site.get(key) {
                evidence[key] = value.clone();
            }
        }
        if let Some(revision) = site["projection"]["basisNativeRevisionId"].as_str() {
            evidence["revisionId"] = json!(revision);
        }
    }
    evidence
}

/// `kindCounts` of an unknown row that holds one site.
fn unknown_kind_counts(site: &Value) -> Value {
    let mut counts = json!({"call":0,"type":0,"import":0,"reference":0});
    if let Some(kind) = site["relationKind"].as_str() {
        counts[kind] = json!(1);
    }
    counts
}

pub(super) fn semantic_evidence(mut evidence: Value, metadata: &SemanticMetadata) -> Value {
    for (key, value) in metadata.iter() {
        evidence[key] = value.into_owned();
    }
    if let Some(revision) = evidence["projection"]["basisNativeRevisionId"].as_str() {
        evidence["revisionId"] = json!(revision);
    }
    evidence
}

pub fn evaluate(
    config: &Config,
    snapshot: &Snapshot,
    refs: &Projection,
    paths: &[String],
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Value> {
    Ok(evaluate_with_layers(config, snapshot, refs, paths, check)?.data)
}

pub(crate) struct Evaluation<'a> {
    pub data: Value,
    pub layers: BTreeMap<&'a str, Option<&'a str>>,
}

pub(crate) fn evaluate_with_layers<'a>(
    config: &'a Config,
    snapshot: &Snapshot,
    refs: &'a Projection,
    paths: &[String],
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Evaluation<'a>> {
    evaluate_with_layers_workers(
        config,
        snapshot,
        refs,
        paths,
        None,
        check,
        crate::parallel::default_workers(),
    )
}

#[cfg(feature = "test-support")]
pub fn evaluate_with_workers(
    config: &Config,
    snapshot: &Snapshot,
    refs: &Projection,
    paths: &[String],
    workers: usize,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Value> {
    Ok(evaluate_with_layers_workers(config, snapshot, refs, paths, None, check, workers)?.data)
}

pub(crate) fn evaluate_with_groups(
    config: &Config,
    snapshot: &Snapshot,
    refs: &Projection,
    paths: &[String],
    grouping: &mut ExplanationGroups<'_>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Value> {
    Ok(evaluate_with_layers_workers(
        config,
        snapshot,
        refs,
        paths,
        Some(grouping),
        check,
        crate::parallel::default_workers(),
    )?
    .data)
}

fn evaluate_with_layers_workers<'a>(
    config: &'a Config,
    snapshot: &Snapshot,
    refs: &'a Projection,
    paths: &[String],
    grouping: Option<&mut ExplanationGroups<'_>>,
    check: &mut (impl FnMut() -> Result<()> + Send),
    workers: usize,
) -> Result<Evaluation<'a>> {
    let base = prepare_with_workers(config, snapshot, paths, check, workers)?;
    // #1273: a resource rule reads the snapshot's interfaces, extracted for this request.
    let interfaces = super::centralize::extract(config, &base, snapshot, refs, check)?;
    evaluate_prepared_with_groups(
        config,
        &base,
        refs,
        interfaces.as_ref(),
        paths,
        grouping,
        check,
    )
}

/// The references of `snapshot` that the evaluation of each of `configs` can use: with every
/// call site classified when one has a `within` access rule (#1266), else as
/// [`crate::references::project_where`] projects them.
#[allow(clippy::too_many_arguments)]
pub fn project_for_rules(
    configs: &[&Config],
    snapshot: &Snapshot,
    paths: &[String],
    prefix: Option<&str>,
    files: Option<&BTreeSet<String>>,
    test_features: &[String],
    sample_limit: usize,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Projection> {
    project_for_rules_with_groups(
        configs,
        snapshot,
        paths,
        prefix,
        files,
        test_features,
        sample_limit,
        None,
        check,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn project_for_rules_with_groups(
    configs: &[&Config],
    snapshot: &Snapshot,
    paths: &[String],
    prefix: Option<&str>,
    files: Option<&BTreeSet<String>>,
    test_features: &[String],
    sample_limit: usize,
    group_path: Option<&str>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Projection> {
    // #1270: the paths of every file's access rules, matched at each site before sampling.
    let selections: Vec<_> = configs
        .iter()
        .flat_map(|config| config.path_selections())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let within = configs.iter().any(|config| config.has_within());
    if !within && selections.is_empty() && group_path.is_none() {
        return crate::references::project_where(
            snapshot,
            paths,
            prefix,
            files,
            test_features,
            sample_limit,
            check,
        );
    }
    let oracle = if within {
        let mut work = Work::new(work::rules_limit(
            snapshot.documents.len(),
            work::snapshot_bytes(snapshot, check)?,
        ));
        Some(super::inheritance::build(
            snapshot,
            &mut work,
            crate::parallel::default_workers(),
            check,
        )?)
    } else {
        None
    };
    crate::references::project_classified(
        snapshot,
        paths,
        prefix,
        files,
        test_features,
        sample_limit,
        crate::references::SiteRules {
            calls: oracle
                .as_ref()
                .map(|oracle| oracle as &dyn crate::references::CallClassifier),
            paths: &selections,
            group_path,
        },
        check,
    )
}

/// Evaluate every document's declaration rules once; `evaluate_prepared` selects from them.
pub(crate) fn prepare(
    config: &Config,
    snapshot: &Snapshot,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<RulesBase> {
    prepare_with_workers(
        config,
        snapshot,
        &[],
        check,
        crate::parallel::default_workers(),
    )
}

fn path_filter(config: &Config, paths: &[String]) -> Result<Vec<GlobSet>> {
    let path_values: Vec<_> = paths
        .iter()
        .map(|p| Spanned::new(0..0, p.clone()))
        .collect();
    let mut budget = 0;
    path_values
        .iter()
        .map(|p| pattern(&config.text, p, true, &mut budget))
        .collect::<Result<Vec<_>>>()
        .map_err(|_| anyhow::anyhow!("invalid_request: invalid rules source path glob"))
}

fn prepare_with_workers(
    config: &Config,
    snapshot: &Snapshot,
    paths: &[String],
    check: &mut (impl FnMut() -> Result<()> + Send),
    workers: usize,
) -> Result<RulesBase> {
    let limit = work::rules_limit(
        snapshot.documents.len(),
        work::snapshot_bytes(snapshot, check)?,
    );
    let filter = path_filter(config, paths)?;
    let mut work = Work::new(limit);
    let source_set = portable_source_set(config, snapshot, &mut work, check)?;
    let inheritance = config
        .roles
        .values()
        .any(|s| s.extends.is_some() || s.implements.is_some());
    let apps = {
        let document_paths: BTreeSet<&str> = snapshot
            .documents
            .iter()
            .map(|doc| doc.key.path.as_str())
            .collect();
        let candidates =
            crate::apps::candidates(&snapshot.manifests, &document_paths, &mut work, check)?;
        // #1569: absorption and hidden manifests are decided outside in, so the root file's
        // patterns never judge a manifest a nested app governs.
        let detected = detect_under(config, &candidates, check)?;
        (
            effective_apps(config, detected.apps, &document_paths)?,
            detected.unread,
        )
    };
    validate_apps(config, &apps.0)?;
    // #1569: the files of a nested app are another scope's, which this file's roles and
    // rules do not select.
    let scopes = Scopes::new(&apps.0);
    let mut source_bytes = 0usize;
    let mut documents = Vec::new();
    // #1569, slice 4: the `$unassigned` rows of a nested scope whose own file forbids
    // unassigned files.
    let mut nested_unassigned = Vec::new();
    for doc in &snapshot.documents {
        check()?;
        if !glob_matches(&filter, &doc.key.path) {
            continue;
        }
        if let Some(root) = scopes.nested(&doc.key.path, &mut work, check)? {
            if let Some(file) = config
                .nested_file(root)
                .filter(|file| file.config.forbid_unassigned)
            {
                nested_unassigned.push(std::sync::Arc::new(super::DocumentRuleRows {
                    unassigned: super::declarations::unassigned_row(&file.config, doc)?,
                    ..Default::default()
                }));
            }
            continue;
        }
        source_bytes = source_bytes.saturating_add(doc.file.text.len());
        ensure!(
            source_bytes <= 256 * 1024 * 1024,
            "bounded_work: selector total source bound"
        );
        documents.push(doc);
    }
    // #1269: the declarations the dependency-declaration policy judges, those of this file's
    // own scope (#1569).
    let declarations =
        super::dependency_declarations::prepare(config, snapshot, &scopes, &mut work, check)?;
    // #1266: `within` classifies every call site by its caller's supertype closure.
    let call_oracle = if config.has_within() {
        Some(super::inheritance::build(
            snapshot, &mut work, workers, check,
        )?)
    } else {
        None
    };
    let mut targets: Targets<'_> = BTreeMap::new();
    let semantic = snapshot
        .documents
        .iter()
        .any(|doc| doc.semantic.producer_id.is_some());
    if semantic && !config.rules.is_empty() {
        for (index, doc) in snapshot.documents.iter().enumerate() {
            for d in &doc.declarations {
                check()?;
                ensure!(work.charge(1), "bounded_work: rules selection budget");
                targets.insert((index, d.syntax_id.as_str()), d);
            }
        }
    }
    let calls = |rule: &super::Rule| rule.constraints.iter().any(|c| c.kind == "calls");
    let uncertain = if semantic && config.rules.iter().any(calls) {
        super::own_declarations::uncertain_calls(snapshot, &documents, &mut work, check)?
    } else {
        Default::default()
    };
    let documents = DocumentEvaluation {
        config,
        targets: &targets,
        uncertain: &uncertain,
        inheritance,
        source_set,
        #[cfg(test)]
        before_document: None,
    }
    .run(&documents, &mut work, workers, check)?;
    let mut documents = documents;
    documents.extend(nested_unassigned);
    let file_modules = super::centralize::file_modules(config, snapshot, &mut work, check)?;
    Ok(RulesBase {
        limit,
        source_set: source_set.map(str::to_owned),
        semantic,
        documents,
        work_used: work.used,
        apps: apps.0,
        unread_manifests: apps.1,
        call_oracle,
        file_modules,
        declarations,
        path_selections: config.path_selections(),
    })
}

/// Layer and external policy over `refs`, joined with the prepared declaration rows of the
/// documents `paths` selects. A file with a resource rule (#1273) also reads `interfaces`,
/// the revision's extraction with its test calls; any other file ignores it.
pub(crate) fn evaluate_prepared<'a>(
    config: &'a Config,
    base: &RulesBase,
    refs: &'a Projection,
    interfaces: Option<&crate::interfaces::Extraction>,
    paths: &[String],
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Evaluation<'a>> {
    evaluate_prepared_with_groups(config, base, refs, interfaces, paths, None, check)
}

pub(crate) fn evaluate_prepared_with_groups<'a>(
    config: &'a Config,
    base: &RulesBase,
    refs: &'a Projection,
    interfaces: Option<&crate::interfaces::Extraction>,
    paths: &[String],
    grouping: Option<&mut ExplanationGroups<'_>>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Evaluation<'a>> {
    let filter = path_filter(config, paths)?;
    evaluate_filtered(config, base, refs, interfaces, filter, grouping, check)
}

impl Config {
    /// The checker's evaluation over exact native source paths. An empty set selects
    /// nothing, and metacharacters in indexed filenames stay literal.
    pub(crate) fn evaluate_architecture_files<'a>(
        &'a self,
        base: &RulesBase,
        refs: &'a Projection,
        interfaces: Option<&crate::interfaces::Extraction>,
        files: &BTreeSet<String>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Evaluation<'a>> {
        let mut builder = globset::GlobSetBuilder::new();
        for path in files {
            check()?;
            builder.add(
                // `escape` leaves a backslash alone, so it must not escape either.
                globset::GlobBuilder::new(&globset::escape(path))
                    .literal_separator(true)
                    .backslash_escape(false)
                    .build()?,
            );
        }
        evaluate_filtered(
            self,
            base,
            refs,
            interfaces,
            vec![builder.build()?],
            None,
            check,
        )
    }
}

fn evaluate_filtered<'a>(
    config: &'a Config,
    base: &RulesBase,
    refs: &'a Projection,
    interfaces: Option<&crate::interfaces::Extraction>,
    filter: Vec<GlobSet>,
    mut grouping: Option<&mut ExplanationGroups<'_>>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Evaluation<'a>> {
    ensure!(
        !config.has_resource_rules() || interfaces.is_some(),
        "store_unavailable: rules interface evidence absent"
    );
    // #1266: `within` judges every call site, so it needs the projection's call classes.
    ensure!(
        !config.has_within() || refs.calls.is_some(),
        "store_unavailable: access rule call classes absent"
    );
    // #1270: and its path rules need the projection's per-site path matches.
    ensure!(
        config
            .path_selections()
            .iter()
            .all(|selection| refs.path_selections.binary_search(selection).is_ok()),
        "store_unavailable: access rule path matches absent"
    );
    let source_set = base.source_set.as_deref();
    let semantic = base.semantic;
    let modules = &refs.modules;
    let layer_patterns = config.pattern_count();
    let mut work = Work::new(base.limit);
    ensure!(
        work.charge(base.work_used),
        "bounded_work: rules document budget"
    );
    ensure!(
        work.charge(modules.len().saturating_mul(layer_patterns)),
        "bounded_work: layer assignment pattern budget"
    );
    let scope = AppScope::new(config, base.apps());
    let mut unassigned = Vec::new();
    let ModuleAssignments {
        assignments,
        module_by_id,
        unassigned_files,
    } = assign_modules(
        config,
        base.apps(),
        modules,
        &filter,
        &mut unassigned,
        &mut work,
        check,
    )?;
    let external_packages = refs.data["externalPackages"]
        .as_array()
        .context("store_unavailable: external package descriptors absent")?;
    let external_assignments =
        assign_external(config, external_packages, &mut unassigned, &mut work, check)?;
    let join = PolicyJoin {
        config,
        filter: &filter,
        scope: &scope,
        source_set,
        assignments: &assignments,
        external_assignments: &external_assignments,
        module_by_id: &module_by_id,
    };
    let mut instances = Vec::new();
    let mut test_only = Vec::new();
    // Production calls a `within` rule could not judge (#1266), by source module (#1475).
    let mut unjudged = BTreeMap::new();
    for (field, test) in [("production", false), ("tests", true)] {
        for (index, edge) in refs.data[field]
            .as_array()
            .context("store_unavailable: references edges absent")?
            .iter()
            .enumerate()
        {
            check()?;
            let rows = if test { &mut test_only } else { &mut instances };
            let calls = refs
                .calls
                .as_ref()
                .and_then(|calls| calls.get(&(test, index)));
            join.edge_rows(
                EdgeInput {
                    edge,
                    test,
                    calls,
                    paths: EdgePathMatches { refs, test, index },
                },
                grouping.as_deref_mut(),
                rows,
                &mut unjudged,
                &mut work,
                check,
            )?;
        }
    }
    if !config.layers.is_empty() || !Scopes::new(base.apps()).is_empty() {
        join.unresolved_rows(
            refs,
            grouping.as_deref_mut(),
            &mut instances,
            &mut test_only,
            check,
        )?;
    }
    // #1273: resource instances, beside `$layers`, `$external` and the access rules.
    let unresolved_endpoints = match interfaces.filter(|_| config.has_resource_rules()) {
        Some(interfaces) => super::centralize::evaluate(
            config,
            base,
            interfaces,
            grouping,
            &filter,
            &mut instances,
            &mut test_only,
            &mut work,
            check,
        )?,
        None => Vec::new(),
    };
    select_prepared(base, &filter, &mut instances, &mut test_only, check)?;
    select_unassigned(base, &filter, &assignments, &mut instances, check)?;
    let declared = super::dependency_declarations::DeclarationRows {
        config,
        filter: &filter,
        assignments: &assignments,
    }
    .push(
        &base.declarations,
        &mut instances,
        &mut test_only,
        &mut work,
        check,
    )?;
    let sort_rows = |rows: &mut Vec<Value>| {
        rows.sort_by_cached_key(|row| {
            (
                row["rule"].to_string(),
                row["target"].to_string(),
                row["destination"].to_string(),
            )
        })
    };
    sort_rows(&mut instances);
    sort_rows(&mut test_only);
    check()?;
    // #1269: only declaration rows add descriptors; without them the references' stand.
    let merged = super::dependency_declarations::with_declared(
        external_packages,
        declared,
        &base.declarations,
        &mut work,
        check,
    )?;
    let external_packages = package_closure(
        merged.as_deref().unwrap_or(external_packages),
        &instances,
        &test_only,
        &unassigned,
        &mut work,
        check,
    )?;
    check()?;
    let partial_files = &refs.data["partialFiles"];
    let mut limitations = limitations(semantic);
    // #1569, slice 4: a nested rules file the file above it absorbed is not read.
    let unread_files = config.nested.unread;
    if unread_files > 0 {
        let n = unread_files;
        limitations.push(format!(
            "{n} nested rules file{} {} not read: the rules file above {} absorbs its Cargo workspace, by an authored app root or a hidden layer.",
            if n == 1 { "" } else { "s" },
            if n == 1 { "was" } else { "were" },
            if n == 1 { "it" } else { "each" },
        ));
    }
    if base.unread_manifests > 0 {
        let n = base.unread_manifests;
        limitations.push(format!(
            "{n} build manifest{} could not be read for app detection (malformed or over the size bound); they detect no app.",
            if n == 1 { "" } else { "s" }
        ));
    }
    let partial = partial_files.as_array().map_or(0, Vec::len);
    if partial > 0 {
        limitations.push(crate::syntax_bounds::limitation(partial));
    }
    let unproved_manifests = base.declarations.unproved();
    if !unproved_manifests.is_empty() {
        limitations.push(super::dependency_declarations::limitation(
            unproved_manifests.len(),
        ));
    }
    if !config.access_rules.is_empty() {
        let unproven = unjudged.values().map(|(_, calls)| calls).sum();
        let endpoints = config.access_index.selects_endpoints().then(|| {
            unresolved_endpoints
                .iter()
                .map(|source| source["calls"].as_u64().unwrap_or(0) as usize)
                .sum()
        });
        limitations.push(access_limitation(
            refs, &filter, unproven, endpoints, check,
        )?);
    }
    // #1475: the per-source figures behind the limitation's call count, for the CLI;
    // MCP leaves the field out.
    let unjudged_calls: Vec<Value> = unjudged
        .into_values()
        .map(|(target, calls)| json!({"target":target,"calls":calls}))
        .collect();
    let app_counts: Vec<Value> = base
        .apps()
        .iter()
        .enumerate()
        .map(|(index, app)| {
            let rows = instances
                .iter()
                .filter(|row| scope.bucket(&assignments, row) == Some(index));
            json!({"name":scope.name(index),"source":app.source,"manifest":app.manifest,"counts":counts(rows)})
        })
        .collect();
    let no_app = counts(
        instances
            .iter()
            .filter(|row| scope.bucket(&assignments, row).is_none()),
    );
    let mut data = json!({"rulesVersion":"rules:v2","indexGeneration":refs.data["indexGeneration"],"indexRevision":refs.data["indexRevision"],"rulesFile":descriptor(config),
        "counts":counts(&instances),"apps":app_counts,"noApp":{"counts":no_app},"testCounts":counts(&test_only),"instances":instances,"testOnly":test_only,"unassigned":unassigned,"unassignedFileCount":unassigned_files,"externalPackages":external_packages,
        "partialFiles":partial_files,"limitations":limitations,UNJUDGED_CALLS:unjudged_calls,super::UNPROVED_MANIFESTS:unproved_manifests,"semanticDocumentStatus":refs.data["semanticDocumentStatus"],"partial":refs.data["partial"]});
    // #1273: with an endpoint selector, each source's unresolved endpoint calls, for the CLI,
    // the rules diff and the ratchet; MCP leaves the field out.
    if config.access_index.selects_endpoints() {
        data[UNRESOLVED_ENDPOINT_CALLS] = json!(unresolved_endpoints);
    }
    // #1569: the nested workspace roots, for the CLI's #1269 comparisons; MCP leaves the
    // field out.
    if let Some(nested) = base.declarations.nested_roots() {
        data[super::NESTED_WORKSPACE_ROOTS] = nested.clone();
    }
    Ok(Evaluation {
        data,
        layers: assignments,
    })
}

/// The layer of every module by path, every module by identity, and the count of modules with
/// no layer.
struct ModuleAssignments<'a> {
    assignments: BTreeMap<&'a str, Option<&'a str>>,
    module_by_id: BTreeMap<String, &'a Value>,
    unassigned_files: usize,
}

/// Assigns every module its layer. Modules with no layer that the filter selects are added to
/// `unassigned`.
fn assign_modules<'a>(
    config: &'a Config,
    apps: &[crate::apps::App],
    modules: &'a [Value],
    filter: &[GlobSet],
    unassigned: &mut Vec<Value>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<ModuleAssignments<'a>> {
    let mut matcher = LayerMatcher::scoped(config, apps);
    let mut unassigned_files = 0usize;
    let mut assignments = BTreeMap::new();
    let mut module_by_id = BTreeMap::new();
    for module in modules {
        check()?;
        let path = module["identity"]["path"]
            .as_str()
            .context("store_unavailable: module path absent")?;
        let layer = matcher.assign(path, work, check)?;
        assignments.insert(path, layer);
        module_by_id.insert(module["identity"].to_string(), module);
        // Owner ruling 2026-10-31 (#559): the list follows the source filter; the total does not.
        // Destinations still resolve across the snapshot.
        if layer.is_none() {
            unassigned_files += 1;
            if glob_matches(filter, path) {
                unassigned.push(module["identity"].clone());
            }
        }
    }
    Ok(ModuleAssignments {
        assignments,
        module_by_id,
        unassigned_files,
    })
}

/// The layer of every external package by identity. Packages with no layer are added to
/// `unassigned`.
fn assign_external<'a>(
    config: &'a Config,
    external_packages: &[Value],
    unassigned: &mut Vec<Value>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<BTreeMap<String, Option<&'a str>>> {
    let mut external_assignments = BTreeMap::new();
    for package in external_packages {
        check()?;
        let identity = &package["identity"];
        let selector = ExternalSelector::from_identity(identity)
            .context("store_unavailable: external package identity absent")?;
        ensure!(
            work.charge(config.layers.len()),
            "bounded_work: external layer assignment budget"
        );
        let layer = config
            .layers
            .iter()
            .find(|(_, layer)| layer.external.contains(&selector))
            .map(|(name, _)| name.as_str());
        external_assignments.insert(identity.to_string(), layer);
        if layer.is_none() {
            unassigned.push(identity.clone());
        }
    }
    Ok(external_assignments)
}

/// The check payload's per-source count of production calls a `within` access rule did not
/// judge (#1475): `[{target, calls}]`, the source module's identity and its count, for every
/// source with one, in identity order. Their sum is the access limitation's call count.
/// Only the CLI prints it; MCP leaves it out.
pub(crate) const UNJUDGED_CALLS: &str = "unjudgedCalls";

/// The check payload's per-source count of production client calls with no proved endpoint
/// (#1273): `[{target, calls}]`, present only when an access rule selects an endpoint. Their
/// sum is the access limitation's endpoint count. The rules diff and the ratchet read them as
/// their sources' unknown evidence; MCP leaves the field out.
pub(crate) const UNRESOLVED_ENDPOINT_CALLS: &str = "unresolvedEndpointCalls";

/// The one limitation of access rules (#1266): what they did not judge. With an endpoint
/// selector (#1273), it also counts the production client calls with no proved endpoint.
fn access_limitation(
    refs: &Projection,
    filter: &[GlobSet],
    unproven: usize,
    endpoints: Option<usize>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<String> {
    let mut unresolved = 0usize;
    for row in refs.data["unresolved"]
        .as_array()
        .context("store_unavailable: unresolved references absent")?
    {
        check()?;
        let path = row["source"]["path"]
            .as_str()
            .context("store_unavailable: unresolved source path absent")?;
        if row["site"]["role"] != "test" && glob_matches(filter, path) {
            unresolved += 1;
        }
    }
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let endpoints = endpoints.map_or(String::new(), |n| {
        format!(", {n} unresolved endpoint call{}", plural(n))
    });
    Ok(format!(
        "Access rules: {unresolved} unresolved reference{}{endpoints} and {unproven} call{} whose inheritance could not be proved, from the selected sources, were not judged.",
        plural(unresolved),
        plural(unproven),
    ))
}

/// One reference edge as the policy join reads it: its role, and its call classes when the
/// projection has them (#1266).
struct EdgeInput<'v> {
    edge: &'v Value,
    test: bool,
    calls: Option<&'v EdgeCalls>,
    paths: EdgePathMatches<'v>,
}

/// Where the projection keeps one edge's sites under each path selection (#1270).
struct EdgePathMatches<'v> {
    refs: &'v Projection,
    test: bool,
    index: usize,
}

impl EdgePathMatches<'_> {
    /// The edge's sites under `selection`; `None` when none matches or is unknown.
    fn get(&self, selection: &PathSelection) -> Option<&EdgePaths> {
        let at = self.refs.path_selections.binary_search(selection).ok()?;
        self.refs.paths.get(&(self.test, self.index, at))
    }
}

/// What the reference passes of `evaluate_prepared` read: the source filter and the layer of
/// every module and external package.
struct PolicyJoin<'a, 'e> {
    config: &'a Config,
    filter: &'e [GlobSet],
    scope: &'e AppScope<'e>,
    source_set: Option<&'e str>,
    assignments: &'e BTreeMap<&'a str, Option<&'a str>>,
    external_assignments: &'e BTreeMap<String, Option<&'a str>>,
    module_by_id: &'e BTreeMap<String, &'a Value>,
}

impl PolicyJoin<'_, '_> {
    /// The `$layers`, `$external` and access-rule rows of one reference edge, pushed to
    /// `rows`. A `within` rule's unproven production calls are added to `unjudged`, under
    /// the edge's source module (#1475).
    fn edge_rows(
        &self,
        input: EdgeInput<'_>,
        mut grouping: Option<&mut ExplanationGroups<'_>>,
        rows: &mut Vec<Value>,
        unjudged: &mut BTreeMap<String, (Value, usize)>,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let EdgeInput {
            edge,
            test,
            calls,
            paths,
        } = input;
        let Self {
            config,
            filter,
            scope,
            source_set,
            assignments,
            external_assignments,
            module_by_id,
        } = *self;
        let source = &edge["source"];
        let target = &edge["target"];
        let path = source["path"]
            .as_str()
            .context("store_unavailable: edge source path absent")?;
        if !glob_matches(filter, path) {
            return Ok(());
        }
        let source_layer = assignments.get(path).copied().flatten();
        // #1569: a source in a nested app is that app's: of this file's policies only the
        // rules that protect a layer judge it, and its external packages are in no layer. It
        // is the app's with or without a layer of its own file (slice 4).
        let nested = scope.nested_path(path);
        let external = ExternalSelector::from_identity(target);
        let target_layer = if nested && external.is_some() {
            None
        } else if external.is_some() {
            *external_assignments
                .get(&target.to_string())
                .context("store_unavailable: edge external package descriptor absent")?
        } else {
            assignments
                .get(
                    target["path"]
                        .as_str()
                        .context("store_unavailable: edge target path absent")?,
                )
                .copied()
                .flatten()
        };
        let denied = !nested
            && external
                .as_ref()
                .is_some_and(|s| config.external_deny.contains(s));
        // #1266: the access rules that select the destination, by one lookup.
        let access = if config.access_rules.is_empty() || (nested && external.is_some()) {
            BTreeSet::new()
        } else {
            ensure!(work.charge(1), "bounded_work: access rule lookup budget");
            config
                .access_index
                .matching(external.as_ref(), target_layer)
        };
        let layered = scope.layered(path);
        if !layered && !denied && access.is_empty() {
            return Ok(());
        }
        let module = module_by_id
            .get(&source.to_string())
            .context("store_unavailable: edge source module absent")?;
        let sites = edge["sites"]
            .as_array()
            .context("store_unavailable: edge sites absent")?;
        ensure!(
            work.charge(1 + sites.len()),
            "bounded_work: rules reference evidence budget"
        );
        let mut evidence = Vec::new();
        for site in sites {
            check()?;
            evidence.push(reference_evidence(module, site));
        }
        let owners = paths.refs.owners.get(&(test, paths.index));
        if layered {
            let (status, mut unresolved) = layer_status(config, scope, source_layer, target_layer);
            if test {
                unresolved.push("test_only".into());
            }
            let mut row = json!({"rule":"$layers","target":source,"destination":target,"sourceLayer":source_layer,"destinationLayer":target_layer,"status":status,
                "excepted":false,"exceptionReason":null,"constraints":[],"evidence":&evidence,"unresolved":unresolved,"referenceCount":edge["count"],"kindCounts":edge["kindCounts"],"projection":edge["projection"]});
            ensure!(
                work.charge(config.exception_count()),
                "bounded_work: exception match budget"
            );
            decorate(config, source_set, &mut row);
            if let Some(grouping) = grouping.as_deref_mut() {
                grouping.record_row(test, &row, owners);
            }
            rows.push(row);
        }
        if denied {
            let unresolved = if test { vec!["test_only"] } else { vec![] };
            let row = json!({"rule":"$external","target":source,"destination":target,"sourceLayer":source_layer,"destinationLayer":target_layer,"status":"deviates",
                "excepted":false,"exceptionReason":null,"constraints":[],"evidence":&evidence,"unresolved":unresolved,"referenceCount":edge["count"],"kindCounts":edge["kindCounts"],"projection":edge["projection"]});
            if let Some(grouping) = grouping.as_deref_mut() {
                grouping.record_row(test, &row, owners);
            }
            rows.push(row);
        }
        let same_layer = target_layer.is_some() && source_layer == target_layer;
        let other_file = external.is_none() && target["path"] != source["path"];
        // Whether this edge's calls were already counted as not judged.
        let mut counted = false;
        for position in access {
            let rule = &config.access_rules[position];
            let unresolved = if test { vec!["test_only"] } else { vec![] };
            let (mut row, owners) = if same_layer {
                // Calls within a layer: between different files, only judged calls count.
                if !rule.within || !other_file {
                    continue;
                }
                let calls =
                    calls.filter(|calls| calls.judged + calls.inherited + calls.unproven > 0);
                let Some(calls) = calls else {
                    continue;
                };
                ensure!(
                    work.charge(
                        calls.judged + calls.inherited + calls.unproven + calls.sites.len()
                    ),
                    "bounded_work: rules reference evidence budget"
                );
                if !test && !counted {
                    if calls.unproven > 0 {
                        unjudged
                            .entry(source.to_string())
                            .or_insert_with(|| (source.clone(), 0))
                            .1 += calls.unproven;
                    }
                    counted = true;
                }
                if calls.judged == 0 {
                    continue;
                }
                let evidence: Vec<Value> = calls
                    .sites
                    .iter()
                    .map(|site| reference_evidence(module, site))
                    .collect();
                let row = json!({"rule":rule.id,"target":source,"destination":target,"sourceLayer":source_layer,"destinationLayer":target_layer,"status":"deviates",
                    "excepted":false,"exceptionReason":null,"constraints":[],"evidence":evidence,"unresolved":unresolved,"referenceCount":calls.judged,
                    "kindCounts":{"call":calls.judged,"type":0,"import":0,"reference":0},"projection":edge["projection"]});
                (row, Some(&calls.owners))
            } else if let Some(selection) = external
                .as_ref()
                .and_then(|package| rule.paths.get(package))
            {
                // #1270: a package selected by path: only its sites under the paths. A proved
                // match wins over a site that may or may not be one, which stays in the
                // details; with no match, the instance is unknown.
                let Some(mode) = &rule.mode else {
                    continue;
                };
                let Some(found) = paths.get(selection) else {
                    continue;
                };
                ensure!(
                    work.charge(1 + found.matched_sites.len() + found.unknown_sites.len()),
                    "bounded_work: rules reference evidence budget"
                );
                let mut unresolved: Vec<&str> = found.reasons.iter().copied().collect();
                if test {
                    unresolved.push("test_only");
                }
                let (status, count, kinds, sites) = if found.matched > 0 {
                    let status = if mode.deviates(path, source_layer) {
                        "deviates"
                    } else {
                        "conforms"
                    };
                    (
                        status,
                        found.matched,
                        &found.matched_kinds,
                        &found.matched_sites,
                    )
                } else {
                    (
                        "unknown",
                        found.unknown,
                        &found.unknown_kinds,
                        &found.unknown_sites,
                    )
                };
                let evidence: Vec<Value> = sites
                    .iter()
                    .map(|site| reference_evidence(module, site))
                    .collect();
                let row = json!({"rule":rule.id,"target":source,"destination":target,"sourceLayer":source_layer,"destinationLayer":target_layer,"status":status,
                    "excepted":false,"exceptionReason":null,"constraints":[],"evidence":evidence,"unresolved":unresolved,"referenceCount":count,
                    "kindCounts":kinds,"projection":edge["projection"]});
                (row, Some(&found.owners))
            } else {
                let Some(mode) = &rule.mode else {
                    continue;
                };
                // #1268: `$non_production` does not evaluate a source that is itself in a
                // `production = false` layer: one map lookup of the source's layer.
                if rule.non_production
                    && source_layer
                        .and_then(|layer| config.layers.get(layer))
                        .is_some_and(|layer| !layer.production)
                {
                    continue;
                }
                let status = if mode.deviates(path, source_layer) {
                    "deviates"
                } else {
                    "conforms"
                };
                let row = json!({"rule":rule.id,"target":source,"destination":target,"sourceLayer":source_layer,"destinationLayer":target_layer,"status":status,
                    "excepted":false,"exceptionReason":null,"constraints":[],"evidence":&evidence,"unresolved":unresolved,"referenceCount":edge["count"],"kindCounts":edge["kindCounts"],"projection":edge["projection"]});
                (row, owners)
            };
            ensure!(
                work.charge(1 + config.exception_count()),
                "bounded_work: exception match budget"
            );
            decorate(config, source_set, &mut row);
            if let Some(grouping) = grouping.as_deref_mut() {
                grouping.record_row(test, &row, owners);
            }
            rows.push(row);
        }
        Ok(())
    }

    /// The `$layers` rows of the unresolved references: one row a source and role, which keeps
    /// every unresolved site of that source.
    fn unresolved_rows(
        &self,
        refs: &Projection,
        mut grouping: Option<&mut ExplanationGroups<'_>>,
        instances: &mut Vec<Value>,
        test_only: &mut Vec<Value>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let Self {
            scope,
            filter,
            assignments,
            module_by_id,
            ..
        } = *self;
        let mut unresolved_positions = BTreeMap::new();
        for unresolved in refs.data["unresolved"]
            .as_array()
            .context("store_unavailable: unresolved references absent")?
        {
            check()?;
            let source = &unresolved["source"];
            let site = &unresolved["site"];
            let path = source["path"]
                .as_str()
                .context("store_unavailable: unresolved source path absent")?;
            let source_layer = assignments.get(path).copied().flatten();
            // A file with no layers has no `$layers` rows; a nested app has its one (#1569),
            // or its own file's (slice 4).
            if !glob_matches(filter, path) || !scope.layered(path) {
                continue;
            }
            let module = module_by_id
                .get(&source.to_string())
                .context("store_unavailable: unresolved source module absent")?;
            let test = site["role"] == "test";
            let mut reasons = vec![
                unresolved["reason"]
                    .as_str()
                    .unwrap_or("reference_unresolved")
                    .to_owned(),
            ];
            if test {
                reasons.push("test_only".into());
            }
            let row = json!({"rule":"$layers","target":source,"destination":null,"sourceLayer":source_layer,"destinationLayer":null,"status":"unknown",
            "excepted":false,"exceptionReason":null,"constraints":[],"evidence":[reference_evidence(module,site)],"unresolved":reasons,"referenceCount":1,"kindCounts":unknown_kind_counts(site)});
            // One unresolved source instance keeps every unresolved observed site.
            let rows = if test {
                &mut *test_only
            } else {
                &mut *instances
            };
            let key = (test, source.to_string());
            if let Some(index) = unresolved_positions.get(&key).copied() {
                merge_unresolved(&mut rows[index], &row, module, site);
            } else {
                unresolved_positions.insert(key, rows.len());
                if let Some(grouping) = grouping.as_deref_mut() {
                    grouping.record_row(
                        test,
                        &row,
                        Some(&refs.unresolved_owners[usize::from(test)]),
                    );
                }
                rows.push(row);
            }
        }
        Ok(())
    }
}

/// One more unresolved site of a source that already has its row.
fn merge_unresolved(existing: &mut Value, row: &Value, module: &Value, site: &Value) {
    existing["referenceCount"] = json!(existing["referenceCount"].as_u64().unwrap_or(0) + 1);
    if let Some(kind) = site["relationKind"].as_str() {
        existing["kindCounts"][kind] =
            json!(existing["kindCounts"][kind].as_u64().unwrap_or(0) + 1);
    }
    existing["evidence"]
        .as_array_mut()
        .expect("constructed evidence array")
        .push(reference_evidence(module, site));
    let reasons = existing["unresolved"]
        .as_array_mut()
        .expect("constructed reason array");
    for reason in row["unresolved"].as_array().expect("constructed reasons") {
        if !reasons.contains(reason) {
            reasons.push(reason.clone());
        }
    }
}

/// The prepared declaration rows of the documents the filter selects.
fn select_prepared(
    base: &RulesBase,
    filter: &[GlobSet],
    instances: &mut Vec<Value>,
    test_only: &mut Vec<Value>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    // Prepared rows carry their document in `target`.
    for (test, rows) in [(false, instances), (true, test_only)] {
        for document in &base.documents {
            let prepared = if test {
                &document.test_only
            } else {
                &document.instances
            };
            for row in prepared {
                check()?;
                let path = row["target"]["path"]
                    .as_str()
                    .context("store_unavailable: rule target path absent")?;
                if glob_matches(filter, path) {
                    rows.push(row.clone());
                }
            }
        }
    }
    Ok(())
}
/// The `$unassigned` instances (#1267) of the production files the filter selects that no
/// layer assigns. Layer assignment stays checkout-wide; the filter only narrows the instances.
fn select_unassigned(
    base: &RulesBase,
    filter: &[GlobSet],
    assignments: &BTreeMap<&str, Option<&str>>,
    instances: &mut Vec<Value>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    for row in base
        .documents
        .iter()
        .filter_map(|document| document.unassigned.as_ref())
    {
        check()?;
        let path = row["target"]["path"]
            .as_str()
            .context("store_unavailable: rule target path absent")?;
        let layer = assignments
            .get(path)
            .context("store_unavailable: rules file module absent")?;
        if layer.is_none() && glob_matches(filter, path) {
            instances.push(row.clone());
        }
    }
    Ok(())
}
const OBSERVED_LIMITATION: &str =
    "Layer results describe observed mapped references, not absence of dependencies.";
const BINDINGS_LIMITATION: &str = "Call and type constraints use selected producer bindings with their proof basis. Historical results are basis-P claims beside native N, never fresh or current absence proofs. Pending endpoints, unbound or dispatched calls and missing relationships remain unknown.";
const NO_BINDINGS_LIMITATION: &str =
    "Calls and type relationships have no admitted bindings and remain unknown.";
const TEST_LIMITATION: &str =
    "testOnly policy statuses are hypothetical and never production violations.";
const PROVENANCE_LIMITATION: &str = "Structural reference provenance attests captured source bytes, not a semantic target association; semantic sites carry their binding's provenance.";

/// The evaluation's limitations: the bindings note says whether any were admitted (#523).
fn limitations(semantic: bool) -> Vec<String> {
    [
        OBSERVED_LIMITATION,
        if semantic {
            BINDINGS_LIMITATION
        } else {
            NO_BINDINGS_LIMITATION
        },
        TEST_LIMITATION,
        PROVENANCE_LIMITATION,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// What a limitation of the evaluation counts, as the codes a compact Explore answer gives in
/// place of its text (#1852): none for a fixed text, and for the partial files, which the
/// answer counts itself. `None` for a text this module does not write.
pub(crate) fn limitation_codes(text: &str) -> Option<Vec<(&'static str, u64)>> {
    let codes: &[&str] = match text {
        OBSERVED_LIMITATION
        | BINDINGS_LIMITATION
        | NO_BINDINGS_LIMITATION
        | TEST_LIMITATION
        | PROVENANCE_LIMITATION => return Some(Vec::new()),
        _ if crate::syntax_bounds::is_limitation(text) => return Some(Vec::new()),
        _ if text.contains(" unresolved endpoint call") => &[
            "unjudgedReferences",
            "unjudgedEndpointCalls",
            "unjudgedCalls",
        ],
        _ if text.starts_with("Access rules: ") => &["unjudgedReferences", "unjudgedCalls"],
        _ if text.starts_with("Declaration rules: ") => &["unprovedManifests"],
        _ if text.contains(" build manifest") => &["unreadManifests"],
        _ if text.contains(" nested rules file") => &["unreadRulesFiles"],
        _ => return None,
    };
    let counts: Vec<u64> = text
        .split(|character: char| !character.is_ascii_digit())
        .filter_map(|digits| digits.parse().ok())
        .collect();
    (counts.len() == codes.len()).then(|| codes.iter().copied().zip(counts).collect())
}

/// [`explain`] found rows of the rule and target, but all of them have a destination and the
/// caller named none. It reads as any other instance that is not there; Explore's grouped
/// read asks for the destination instead (#1903).
#[derive(Debug)]
pub(crate) struct DestinationNeeded;
impl std::fmt::Display for DestinationNeeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not_found: rule instance")
    }
}
impl std::error::Error for DestinationNeeded {}

pub fn explain(
    mut payload: Value,
    rule: &str,
    target: &Value,
    destination: Option<&Value>,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> Result<Value> {
    if let Some(destination) = destination.filter(|d| d["kind"] == "endpoint") {
        // #1273: an endpoint destination is exactly `{kind, method, pathTemplate}`.
        ensure!(
            super::valid_endpoint(destination),
            "invalid_request: malformed endpoint destination"
        );
    } else if let Some(destination) = destination.filter(|d| {
        d.get("kind").is_some() || d.get("package").is_some() || d.get("standardLibrary").is_some()
    }) {
        let identity: crate::references::external::ExternalIdentity =
            serde_json::from_value(destination.clone())
                .context("invalid_request: malformed external destination identity")?;
        ensure!(
            !identity.source_set_id.is_empty()
                && crate::references::external::valid_package(
                    &identity.language,
                    &identity.package,
                    identity.standard_library
                ),
            "invalid_request: malformed external destination identity"
        );
    }
    let mut found = false;
    let mut others = false;
    if let Some(fields) = payload.as_object_mut() {
        fields.remove("apps");
        fields.remove("noApp");
    }
    for (field, count_field) in [("instances", "counts"), ("testOnly", "testCounts")] {
        let rows = payload[field]
            .as_array_mut()
            .context("store_unavailable: rules rows absent")?;
        rows.retain(|row| {
            let of_target = row["rule"] == rule && row["target"] == *target;
            others |= of_target;
            of_target
                && destination.map_or(row["destination"].is_null(), |d| row["destination"] == *d)
        });
        found |= !rows.is_empty();
        let count = counts(&*rows);
        payload[count_field] = count;
    }
    if !found && others && destination.is_none() {
        return Err(DestinationNeeded.into());
    }
    ensure!(found, "not_found: rule instance");
    // #912: the informational unassigned catalog keeps only the explained instances'
    // own ends (their source or destination). `unassignedFileCount` stays checkout-wide,
    // and `trellis rules check` lists the whole catalog.
    let ends: BTreeSet<String> = ["instances", "testOnly"]
        .into_iter()
        .flat_map(|field| payload[field].as_array().expect("checked rows"))
        .flat_map(|row| [row["target"].to_string(), row["destination"].to_string()])
        .collect();
    payload["unassigned"]
        .as_array_mut()
        .context("store_unavailable: unassigned catalog absent")?
        .retain(|identity| ends.contains(&identity.to_string()));
    payload["externalPackages"] = json!(package_closure(
        payload["externalPackages"]
            .as_array()
            .context("store_unavailable: external package descriptors absent")?,
        payload["instances"].as_array().expect("checked instances"),
        payload["testOnly"].as_array().expect("checked test rows"),
        payload["unassigned"]
            .as_array()
            .context("store_unavailable: unassigned catalog absent")?,
        // This is a subset of an admitted evaluation, whose request limit was <= this ceiling.
        &mut Work::new(work::RULES_CEILING),
        check,
    )?);
    Ok(payload)
}
