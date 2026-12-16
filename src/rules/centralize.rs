//! Resource rules (#1273): `[[centralize]]`, which says one owner uses each resource, and the
//! endpoint destinations of access rules. The first resource kind is the API endpoint: a
//! server route by its `(method, pathTemplate)`, and its sites the client calls that reach it.
use super::{
    COLLECTION_LIMIT, Config, RawCentralize, RulesBase, apps::LayerMatcher, error, glob_matches,
};
use crate::interfaces::{CallRole, ClientCall, Confidence, Extraction, Route};
use crate::references::work::{self, Work};
use anyhow::{Context, Result, ensure};
use globset::GlobSet;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use toml::Spanned;

/// The typed failure of a resource evaluation past its Work.
const BUDGET: &str = "bounded_work: centralize resource budget";

/// Evidence entries one resource instance keeps, as a reference pair does.
const EVIDENCE: usize = super::DIFF_EVIDENCE;

/// What makes two sites one owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Owner {
    /// Each source file.
    File,
    /// The nearest directory, with Rust's `x.rs` beside `x/` in `x/`.
    Module,
    /// The file's layer; a file in no layer is its own owner.
    Layer,
}

/// One authored `[[centralize]]` table.
pub(super) struct CentralizeRule {
    pub(super) id: String,
    pub(super) owner: Owner,
    /// `access = "write"`: only writing sites count.
    pub(super) write: bool,
}

/// The `[[centralize]]` entries, after `[[access_rules]]`: their IDs join `ids`, the one ID set.
pub(super) fn parse(
    text: &str,
    raw: Vec<Spanned<RawCentralize>>,
    ids: &mut BTreeSet<String>,
) -> Result<Vec<CentralizeRule>> {
    raw.into_iter()
        .map(|rule| parse_one(text, rule, ids))
        .collect()
}

fn parse_one(
    text: &str,
    raw: Spanned<RawCentralize>,
    ids: &mut BTreeSet<String>,
) -> Result<CentralizeRule> {
    let span = raw.span();
    let RawCentralize {
        id,
        resources,
        owner,
        access,
        reason,
    } = raw.into_inner();
    let schema =
        |span: std::ops::Range<usize>, message: &str| error(text, span, "schema", "token", message);
    if id.get_ref().trim().is_empty()
        || id.get_ref().starts_with('$')
        || !ids.insert(id.get_ref().clone())
    {
        return Err(error(
            text,
            id.span(),
            "reference",
            "token",
            "duplicate, reserved or blank rule id",
        ));
    }
    let Some(resources) = resources else {
        return Err(schema(span, "a centralize rule requires resources"));
    };
    let resources_span = resources.span();
    let resources = resources.into_inner();
    if resources.is_empty() {
        return Err(schema(
            resources_span,
            "centralize resources must not be empty",
        ));
    }
    if resources.len() > COLLECTION_LIMIT {
        return Err(error(
            text,
            resources[COLLECTION_LIMIT].span(),
            "too_large",
            "token",
            "centralize resources exceed 1024 entries",
        ));
    }
    // Repeats deduplicate; `endpoint` is the one kind so far.
    for resource in &resources {
        if resource.get_ref() != "endpoint" {
            return Err(error(
                text,
                resource.span(),
                "selector",
                "token",
                "unknown resource kind",
            ));
        }
    }
    let owner = match owner.as_ref().map(|value| value.get_ref().as_str()) {
        None | Some("layer") => Owner::Layer,
        Some("file") => Owner::File,
        Some("module") => Owner::Module,
        Some(_) => {
            return Err(schema(
                owner.expect("checked owner").span(),
                "owner must be \"file\", \"module\" or \"layer\"",
            ));
        }
    };
    let write = match access.as_ref().map(|value| value.get_ref().as_str()) {
        None | Some("any") => false,
        Some("write") => true,
        Some(_) => {
            return Err(schema(
                access.expect("checked access").span(),
                "access must be \"any\" or \"write\"",
            ));
        }
    };
    if let Some(reason) = &reason
        && reason.get_ref().trim().is_empty()
    {
        return Err(schema(
            reason.span(),
            "centralize rule reason must not be blank",
        ));
    }
    Ok(CentralizeRule {
        id: id.into_inner(),
        owner,
        write,
    })
}

/// Every document's file module, by path, for the instances of call sites (#1273): its
/// identity, revision and provenance. Empty unless the file has a resource rule.
pub(super) fn file_modules(
    config: &Config,
    snapshot: &crate::references::Snapshot,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<BTreeMap<String, Value>> {
    let mut modules = BTreeMap::new();
    if !config.has_resource_rules() {
        return Ok(modules);
    }
    for doc in &snapshot.documents {
        check()?;
        ensure!(work.charge(1), BUDGET);
        let mut roots = doc
            .declarations
            .iter()
            .filter(|d| d.kind == "module" && d.ancestors.is_empty());
        if let (Some(root), None) = (roots.next(), roots.next()) {
            modules.insert(
                doc.key.path.clone(),
                json!({"identity":super::identity(root),"revisionId":root.revision_id,
                    "provenanceId":root.provenance_id}),
            );
        }
    }
    Ok(modules)
}

/// The interfaces a read without an architecture core evaluates with (#1273): extracted here,
/// with their test calls, when the file has a resource rule; `None` otherwise.
/// `refs` gives the Rust documents' crate bindings (#1274), checkout-wide whatever it selects.
pub(crate) fn extract(
    config: &Config,
    base: &RulesBase,
    snapshot: &crate::references::Snapshot,
    refs: &crate::references::Projection,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Option<Extraction>> {
    if !config.has_resource_rules() {
        return Ok(None);
    }
    let mut work = Work::new(work::rules_limit(
        snapshot.documents.len(),
        work::snapshot_bytes(snapshot, check)?,
    ));
    let wrappers = config.interface_wrappers();
    // App-scoped wrappers (#855) need each script file's app, as a core's extraction does.
    let apps = if wrappers.iter().any(|wrapper| wrapper.app.is_some()) {
        super::apps::file_apps(
            config,
            base,
            snapshot
                .documents
                .iter()
                .filter(|doc| matches!(doc.key.language.as_str(), "javascript" | "typescript"))
                .map(|doc| doc.key.path.as_str()),
            &mut work,
            check,
        )?
    } else {
        BTreeMap::new()
    };
    Ok(Some(
        crate::interfaces::extract_keeping(
            snapshot,
            wrappers,
            &apps,
            &refs.rust_crates,
            &mut work,
            None,
            None,
            true,
            check,
        )?
        .0,
    ))
}

/// One client call as a resource site.
struct Site<'e> {
    call: &'e ClientCall,
    /// The route it reached, and how firmly.
    matched: Option<(&'e Route, Confidence)>,
    /// A test site: reported in `testOnly`, never counted.
    test: bool,
}

impl Site<'_> {
    fn identity(&self) -> Option<(&str, &str)> {
        self.matched
            .map(|(route, _)| (route.method.as_str(), route.path_template.as_str()))
    }

    /// Whether the call's own method may write: anything but a read. An unreadable method
    /// may write.
    fn may_write(&self) -> bool {
        self.method().is_none_or(|method| {
            !["GET", "HEAD", "OPTIONS", "TRACE"]
                .iter()
                .any(|read| method.eq_ignore_ascii_case(read))
        })
    }

    /// The call's written method: a matched one, or `TRACE` (#1273), which no route matches.
    fn method(&self) -> Option<&str> {
        self.call.method.as_deref().or(self.call.other_method)
    }

    /// Why an unresolved site has no resource.
    fn unresolved(&self) -> &'static str {
        if self.method().is_none() || self.call.path_template.is_none() {
            "endpoint_unreadable"
        } else {
            "endpoint_unmatched"
        }
    }
}

/// An endpoint destination.
fn destination((method, path_template): (&str, &str)) -> Value {
    json!({"kind":"endpoint","method":method,"pathTemplate":path_template})
}

/// One site as rule evidence: a `call` item at the call, with the request as written.
fn evidence(module: &Value, site: &Site<'_>) -> Value {
    let call = site.call;
    let caller = call.caller.as_ref().map(|caller| json!(caller));
    let confidence = site
        .matched
        .map_or(Confidence::Unresolved, |(_, confidence)| confidence);
    json!({"document":call.document,"revisionId":module["revisionId"],"range":call.range,"kind":"call",
        "syntaxId":caller.as_ref().map_or(Value::Null, |caller| caller["syntaxId"].clone()),
        "callId":call.call_id,"provenanceId":module["provenanceId"],"lines":call.lines,
        "caller":caller,"callerReason":call.caller_reason,"relationKind":"call",
        "request":{"method":call.method.as_deref().or(call.other_method),"pathTemplate":call.path_template,"confidence":confidence}})
}

/// What resource evaluation reads besides the rules: each file's module and layer, by path,
/// computed once and charged.
struct Files<'a, 'b, 'd> {
    config: &'a Config,
    base: &'b RulesBase,
    grouping: Option<&'b mut super::ExplanationGroups<'d>>,
    matcher: LayerMatcher<'a>,
    layers: BTreeMap<String, Option<&'a str>>,
    /// The directories that hold an indexed Rust file, when a `module` owner needs them.
    rust_directories: Option<BTreeSet<String>>,
    owners: BTreeMap<(Owner, String), String>,
}

impl<'a> Files<'a, '_, '_> {
    fn module(&self, path: &str) -> Result<&Value> {
        self.base
            .file_modules
            .get(path)
            .context("store_unavailable: rules file module absent")
    }

    fn layer(
        &mut self,
        path: &str,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<&'a str>> {
        if let Some(layer) = self.layers.get(path) {
            return Ok(*layer);
        }
        let patterns: usize = self
            .config
            .layers
            .values()
            .map(|layer| layer.patterns.len())
            .sum();
        ensure!(
            work.charge(patterns),
            "bounded_work: layer assignment pattern budget"
        );
        let layer = self.matcher.select(path, work, check)?;
        self.layers.insert(path.to_owned(), layer);
        Ok(layer)
    }

    /// The owner of a production file under `owner`, charged once per file and mode.
    fn owner(
        &mut self,
        owner: Owner,
        path: &str,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<String> {
        if let Some(key) = self.owners.get(&(owner, path.to_owned())) {
            return Ok(key.clone());
        }
        ensure!(work.charge(1), BUDGET);
        let key = match owner {
            Owner::File => format!("file:{path}"),
            Owner::Layer => match self.layer(path, work, check)? {
                Some(layer) => format!("layer:{layer}"),
                // A file in no layer is its own owner, never merged with another.
                None => format!("file:{path}"),
            },
            Owner::Module => {
                if self.rust_directories.is_none() {
                    let mut directories = BTreeSet::new();
                    for (file, module) in &self.base.file_modules {
                        check()?;
                        ensure!(work.charge(1), BUDGET);
                        if module["identity"]["language"] != "rust" {
                            continue;
                        }
                        let mut rest = file.as_str();
                        while let Some((parent, _)) = rest.rsplit_once('/') {
                            if !directories.insert(parent.to_owned()) {
                                break;
                            }
                            rest = parent;
                        }
                    }
                    self.rust_directories = Some(directories);
                }
                let directories = self.rust_directories.as_ref().expect("computed");
                format!("module:{}", module_of(path, directories))
            }
        };
        self.owners.insert((owner, path.to_owned()), key.clone());
        Ok(key)
    }
}

/// The module of a file (owner ruling 2026-12-03, OQ-7): the directory that holds it, except
/// that a Rust `x.rs` beside a directory `x/` that holds indexed Rust files is in `x/`.
/// `mod.rs`, `lib.rs`, `__init__.py` and `index.*` are in their own directory.
pub(super) fn module_of<'p>(path: &'p str, rust_directories: &BTreeSet<String>) -> &'p str {
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
    if let Some(stem) = path.strip_suffix(".rs")
        && !matches!(name, "mod.rs" | "lib.rs")
        && rust_directories.contains(stem)
    {
        return stem;
    }
    directory
}

/// The rows of one resource rule's instances on one side, by `(test, path, identity)`.
type Grouped<'s, 'e> = BTreeMap<(bool, &'s str, (&'s str, &'s str)), Vec<&'s Site<'e>>>;

/// The sites of the endpoint access-rule instances, by `(rule position, test, path, identity)`.
type Access<'s, 'e> = BTreeMap<(usize, bool, &'s str, (&'s str, &'s str)), Vec<&'s Site<'e>>>;

/// Everything resource evaluation adds to a check (#1273): each `[[centralize]]` rule's
/// instances and the access rules' endpoint instances, in `instances` and `test_only`.
/// Returns, when an access rule selects an endpoint, each selected source's production calls
/// with no proved endpoint, as `[{target, calls}]` in source order: the access limitation
/// counts them, and the rules diff and ratchet read them as that source's unknown evidence.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate(
    config: &Config,
    base: &RulesBase,
    interfaces: &Extraction,
    grouping: Option<&mut super::ExplanationGroups<'_>>,
    filter: &[GlobSet],
    instances: &mut Vec<Value>,
    test_only: &mut Vec<Value>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<Value>> {
    // Decision 0011 (#988): a Rust site gated only by `test-support` is test only when
    // `test_features` names it.
    let support_is_test = config.test_features().iter().any(|f| f == "test-support");
    let route = |found: &Option<crate::interfaces::Match>| {
        found.map(|found| (&interfaces.routes[found.route], found.confidence))
    };
    // #1569: a call in a nested app is that app's scope's, which this file's resource rules
    // do not judge or count.
    let scopes = super::apps::Scopes::new(base.apps());
    // #1274: a call whose client identity is not proved is no rule site, not even an
    // unknown one; #788 readers still show it.
    let mut sites = Vec::new();
    for (call, found) in interfaces.calls.iter().zip(&interfaces.matched) {
        check()?;
        if !call.proved || scopes.nested(&call.document.path, work, check)?.is_some() {
            continue;
        }
        sites.push(Site {
            call,
            matched: route(found),
            test: false,
        });
    }
    for (call, found) in interfaces.test_calls.iter().zip(&interfaces.test_matched) {
        check()?;
        if !call.proved || scopes.nested(&call.document.path, work, check)?.is_some() {
            continue;
        }
        sites.push(Site {
            call,
            matched: route(found),
            test: call.role == CallRole::Test || support_is_test,
        });
    }
    let endpoint_selectors = config.access_index.endpoint_selectors();
    ensure!(
        work.charge(
            sites
                .len()
                .saturating_mul(config.centralize.len() + endpoint_selectors)
        ),
        BUDGET
    );
    let mut files = Files {
        config,
        base,
        grouping,
        matcher: LayerMatcher::new(config),
        layers: BTreeMap::new(),
        rust_directories: None,
        owners: BTreeMap::new(),
    };
    for rule in &config.centralize {
        centralize(
            rule, &sites, &mut files, filter, instances, test_only, work, check,
        )?;
    }
    if endpoint_selectors == 0 {
        return Ok(Vec::new());
    }
    access(
        &sites, &mut files, filter, instances, test_only, work, check,
    )
}

/// One `[[centralize]]` rule's instances: one per source file and endpoint, and one `unknown`
/// instance per source file with calls that reach no proved endpoint.
#[allow(clippy::too_many_arguments)]
fn centralize(
    rule: &CentralizeRule,
    sites: &[Site<'_>],
    files: &mut Files<'_, '_, '_>,
    filter: &[GlobSet],
    instances: &mut Vec<Value>,
    test_only: &mut Vec<Value>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    // Production owners count checkout-wide; the filter narrows only the instances.
    let mut owners: BTreeMap<(&str, &str), BTreeSet<String>> = BTreeMap::new();
    let mut counted: Grouped<'_, '_> = BTreeMap::new();
    let mut unknown: BTreeMap<(bool, &str), Vec<&Site<'_>>> = BTreeMap::new();
    for site in sites {
        check()?;
        let path = site.call.document.path.as_str();
        // Under `access = "write"` a read is never judged, and an unresolved call that
        // proves to be a read could never count.
        if rule.write && !site.may_write() {
            continue;
        }
        match site.identity() {
            Some(identity) => {
                if !site.test {
                    let owner = files.owner(rule.owner, path, work, check)?;
                    owners.entry(identity).or_default().insert(owner);
                }
                counted
                    .entry((site.test, path, identity))
                    .or_default()
                    .push(site);
            }
            None => unknown.entry((site.test, path)).or_default().push(site),
        }
    }
    for ((test, path, identity), found) in counted {
        check()?;
        if !glob_matches(filter, path) {
            continue;
        }
        let mut count = owners.get(&identity).map_or(0, BTreeSet::len);
        if test {
            // Hypothetical: the production owners and this file's own.
            let own = files.owner(rule.owner, path, work, check)?;
            if !owners.get(&identity).is_some_and(|set| set.contains(&own)) {
                count += 1;
            }
        }
        let status = if count >= 2 { "deviates" } else { "conforms" };
        let mut row = row(
            &rule.id,
            destination(identity),
            files,
            path,
            &found,
            test,
            work,
            check,
        )?;
        row["status"] = json!(status);
        row["owners"] = json!(count);
        if test {
            &mut *test_only
        } else {
            &mut *instances
        }
        .push(row);
    }
    for ((test, path), found) in unknown {
        check()?;
        if !glob_matches(filter, path) {
            continue;
        }
        let mut row = row(
            &rule.id,
            Value::Null,
            files,
            path,
            &found,
            test,
            work,
            check,
        )?;
        let mut reasons: Vec<&str> = ["endpoint_unreadable", "endpoint_unmatched"]
            .into_iter()
            .filter(|reason| found.iter().any(|site| site.unresolved() == *reason))
            .collect();
        if test {
            reasons.push("test_only");
        }
        row["unresolved"] = json!(reasons);
        if test {
            &mut *test_only
        } else {
            &mut *instances
        }
        .push(row);
    }
    Ok(())
}

/// The fields every resource row shares: its rule, its source file, its sites as evidence and
/// their count. Its status is `unknown` until the caller sets it.
#[allow(clippy::too_many_arguments)]
fn row(
    rule: &str,
    destination: Value,
    files: &mut Files<'_, '_, '_>,
    path: &str,
    found: &[&Site<'_>],
    test: bool,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Value> {
    let layer = files.layer(path, work, check)?;
    let module = files.module(path)?;
    ensure!(work.charge(found.len().min(EVIDENCE)), BUDGET);
    let evidence: Vec<Value> = found
        .iter()
        .take(EVIDENCE)
        .map(|site| evidence(module, site))
        .collect();
    let unresolved: Vec<&str> = if test { vec!["test_only"] } else { vec![] };
    let row = json!({"rule":rule,"target":module["identity"],"destination":destination,"sourceLayer":layer,
         "destinationLayer":null,"status":"unknown","excepted":false,"exceptionReason":null,"constraints":[],
         "evidence":evidence,"unresolved":unresolved,"referenceCount":found.len()});
    if let Some(grouping) = files.grouping.as_deref_mut() {
        grouping.record_calls(test, &row, found.iter().map(|site| &site.call.range), check)?;
    }
    Ok(row)
}

/// The access rules' endpoint instances: one per rule, source file and selected endpoint,
/// deviating when the source is not allowed. Returns each selected source's production calls
/// with no proved endpoint, as `[{target, calls}]`.
fn access(
    sites: &[Site<'_>],
    files: &mut Files<'_, '_, '_>,
    filter: &[GlobSet],
    instances: &mut Vec<Value>,
    test_only: &mut Vec<Value>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<Value>> {
    let config = files.config;
    let mut unresolved: BTreeMap<&str, u64> = BTreeMap::new();
    let mut grouped: Access<'_, '_> = BTreeMap::new();
    for site in sites {
        check()?;
        let path = site.call.document.path.as_str();
        if !glob_matches(filter, path) {
            continue;
        }
        let Some(identity) = site.identity() else {
            if !site.test {
                *unresolved.entry(path).or_insert(0) += 1;
            }
            continue;
        };
        for position in config
            .access_index
            .matching_endpoint(identity.0, identity.1)
        {
            grouped
                .entry((position, site.test, path, identity))
                .or_default()
                .push(site);
        }
    }
    for ((position, test, path, identity), found) in grouped {
        check()?;
        let rule = &config.access_rules[position];
        let mode = rule
            .mode
            .as_ref()
            .context("store_unavailable: endpoint access rule mode absent")?;
        let layer = files.layer(path, work, check)?;
        let status = if mode.deviates(path, layer) {
            "deviates"
        } else {
            "conforms"
        };
        let mut row = row(
            &rule.id,
            destination(identity),
            files,
            path,
            &found,
            test,
            work,
            check,
        )?;
        row["status"] = json!(status);
        if test {
            &mut *test_only
        } else {
            &mut *instances
        }
        .push(row);
    }
    let mut sources = Vec::with_capacity(unresolved.len());
    for (path, calls) in unresolved {
        check()?;
        sources.push(json!({"target":files.module(path)?["identity"],"calls":calls}));
    }
    Ok(sources)
}

#[cfg(test)]
#[path = "centralize_tests.rs"]
mod tests;
