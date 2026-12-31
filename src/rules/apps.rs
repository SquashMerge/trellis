//! Apps under the rules: the effective inventory, layer matching, `AppScope` and
//! `AppAssignment`, and the checks of authored app names.
use super::{
    Config, ExceptionKind, RulesBase,
    bundle::{NestedFile, relocate},
    error, glob_language,
};
use crate::references::{
    Projection, Snapshot,
    work::{self, Work},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The outcome of every build manifest in `snapshot`, under its own work budget. The budget
/// is sized like rules preparation's, from the whole admitted snapshot, so a manifest that
/// rules preparation can parse is parsed here too.
pub(crate) fn app_candidates(
    snapshot: &Snapshot,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<crate::apps::Candidates> {
    let documents: BTreeSet<&str> = snapshot
        .documents
        .iter()
        .map(|document| document.key.path.as_str())
        .collect();
    let mut work = Work::new(work::rules_limit(
        snapshot.documents.len(),
        work::snapshot_bytes(snapshot, check)?,
    ));
    crate::apps::candidates(&snapshot.manifests, &documents, &mut work, check)
}

/// The prompt's `payload.apps` (#783, #794): the effective apps against `config`'s bytes, so a
/// manifest a hidden layer selects is left out and authored apps shadow the detected apps
/// under their roots. Without a config every manifest is listed. The authored apps are not
/// checked against the snapshot here; `trellis rules check` reports those errors.
pub(crate) fn prompt_apps(
    config: Option<&Config>,
    candidates: &crate::apps::Candidates,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<Value>> {
    let authored = config.map(Config::authored_apps).unwrap_or_default();
    let detected = match config {
        Some(config) => detect_under(config, candidates, check)?.apps,
        None => unruled_apps(candidates, check)?,
    };
    Ok(crate::apps::effective(authored, detected)
        .into_iter()
        .map(|app| {
            json!({"name": app.name, "source": app.source, "kind": app.kind,
                "manifest": app.manifest, "roots": app.roots, "entries": app.entries})
        })
        .collect())
}

/// The effective app inventory of a snapshot (#794): `config`'s authored apps, then the
/// `detected` apps they do not shadow. In name order, the first authored app with a problem
/// fails: a root with no snapshot document under it is a `reference` error at the root, and a
/// name that a surviving detected app also has is an `ambiguity` error at the table.
pub(super) fn effective_apps(
    config: &Config,
    detected: Vec<crate::apps::App>,
    documents: &BTreeSet<&str>,
) -> Result<Vec<crate::apps::App>> {
    let apps = crate::apps::effective(config.authored_apps(), detected);
    validate_nested_apps(config, &apps, documents)?;
    for authored in &config.apps {
        for (root, span) in &authored.roots {
            let found = if root == "." {
                !documents.is_empty()
            } else {
                let prefix = format!("{root}/");
                documents
                    .range::<&str, _>(prefix.as_str()..)
                    .next()
                    .is_some_and(|path| path.starts_with(&prefix))
            };
            if !found {
                return Err(error(
                    &config.text,
                    span.clone(),
                    "reference",
                    "token",
                    format!(
                        "app {} names root {root}, but no indexed document lies under it",
                        authored.name
                    ),
                ));
            }
        }
        let manifests: Vec<&str> = apps
            .iter()
            .filter(|app| {
                app.source == crate::apps::AppSource::Manifest && app.name == authored.name
            })
            .filter_map(|app| app.manifest.as_deref())
            .collect();
        if !manifests.is_empty() {
            return Err(error(
                &config.text,
                authored.span.clone(),
                "ambiguity",
                "token",
                format!(
                    "app {} is authored here and also detected by {}; author it at the detected root to replace that app",
                    authored.name,
                    manifests.join(" and ")
                ),
            ));
        }
    }
    Ok(apps)
}

/// The valid effective apps of `manifests` under `config`, and how many manifests were unread.
pub(super) fn ruled_apps(
    config: &Config,
    manifests: &[crate::architecture_inputs::ManifestInput],
    documents: &BTreeSet<&str>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<(Vec<crate::apps::App>, usize)> {
    let candidates = crate::apps::candidates(manifests, documents, work, check)?;
    // #1569: absorption and hidden manifests are decided outside in, so the root file's
    // patterns never judge a manifest a nested app governs.
    let detected = detect_under(config, &candidates, check)?;
    let apps = effective_apps(config, detected.apps, documents)?;
    validate_apps(config, &apps)?;
    Ok((apps, detected.unread))
}

/// Whether `literal` names an app or a layer (#2134), from the inputs a core detects them
/// with: a revision's manifests and documents, and the captured rules file. The work budget
/// is never above the core's, so a name the core could not judge is not judged here either.
pub(crate) fn names_app_or_layer(
    config: Option<&Config>,
    manifests: &[crate::architecture_inputs::ManifestInput],
    documents: &BTreeSet<&str>,
    literal: &str,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<bool> {
    let bytes = manifests
        .iter()
        .filter_map(|manifest| manifest.bytes.as_ref())
        .fold(0usize, |total, bytes| total.saturating_add(bytes.len()));
    let mut work = Work::new(work::rules_limit(documents.len(), bytes));
    let apps = match config {
        Some(config) => ruled_apps(config, manifests, documents, &mut work, check)?.0,
        None => unruled_apps(
            &crate::apps::candidates(manifests, documents, &mut work, check)?,
            check,
        )?,
    };
    Ok(apps
        .iter()
        .any(|app| app.name == literal || app.manifest.as_deref() == Some(literal))
        || config.is_some_and(|config| {
            config
                .architecture_layers(&apps)
                .into_iter()
                .any(|(layer, of)| {
                    let selectors = of
                        .iter()
                        .flat_map(|&app| {
                            [Some(apps[app].name.as_str()), apps[app].manifest.as_deref()]
                        })
                        .flatten();
                    names_layer(literal, &layer, selectors)
                })
        }))
}

/// Whether `literal` names `layer`: by its name, or as `<app>::<layer>` by a name or manifest
/// path of one of its apps.
pub(crate) fn names_layer<'a>(
    literal: &str,
    layer: &str,
    mut selectors: impl Iterator<Item = &'a str>,
) -> bool {
    literal == layer
        || literal
            .strip_suffix(layer)
            .and_then(|rest| rest.strip_suffix("::"))
            .is_some_and(|app| selectors.any(|selector| selector == app))
}

/// Whether an indexed document lies under the checkout-relative `root`.
fn documents_under(documents: &BTreeSet<&str>, root: &str) -> bool {
    if root == "." {
        return !documents.is_empty();
    }
    let prefix = format!("{root}/");
    documents
        .range::<&str, _>(prefix.as_str()..)
        .next()
        .is_some_and(|path| path.starts_with(&prefix))
}

/// The apps each nested rules file authors (#1569, slice 4), for the nested apps in `apps`: a
/// root with no indexed document under it is a `reference` error, and a reported name that
/// another app of the inventory has is an `ambiguity` error, each located in its file.
fn validate_nested_apps(
    config: &Config,
    apps: &[crate::apps::App],
    documents: &BTreeSet<&str>,
) -> Result<()> {
    let scopes: BTreeSet<&str> = apps.iter().filter_map(|app| app.nested_root()).collect();
    for file in config.nested_files() {
        if !scopes.contains(file.root.as_str()) {
            continue;
        }
        for authored in &file.config.apps {
            let located = |span: std::ops::Range<usize>, kind: &str, message: String| {
                relocate(
                    &file.path,
                    error(&file.config.text, span, kind, "token", message),
                )
            };
            for (root, span) in &authored.roots {
                if !documents_under(documents, &join(&file.root, root)) {
                    return Err(located(
                        span.clone(),
                        "reference",
                        format!(
                            "app {} names root {root}, but no indexed document lies under it",
                            authored.name
                        ),
                    ));
                }
            }
            let name = file.report(&authored.name);
            let named = apps.iter().filter(|app| app.name == name).count();
            if named > 1 {
                return Err(located(
                    authored.span.clone(),
                    "ambiguity",
                    format!(
                        "app {} is reported as {name}, which another app is named",
                        authored.name
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// The checkout-relative path of `path`, written relative to the nested root `root`; `.` is
/// the root itself.
pub(super) fn join(root: &str, path: &str) -> String {
    match (root, path) {
        (".", path) => path.to_owned(),
        (root, ".") => root.to_owned(),
        (root, path) => format!("{root}/{path}"),
    }
}

/// The private payload field that carries [`path_apps`] to the MCP aggregation (#837). The
/// MCP layer removes it before it answers.
pub(crate) const PATH_APPS: &str = "_pathApps";

/// The app of every module that `references` emits, for a references read's
/// `groupBy:"package"` (#837): `{path: manifest|null}`, null for a file in no app. It is the
/// rules check's and the Architecture summary's file assignment. With a rules file, `apps`
/// are the rules base's apps (a manifest a hidden layer selects is no app) and `layers` is
/// the whole checkout's layer assignment from the same evaluation check runs, so `package`
/// fails exactly when check does; a file's app is [`AppScope::file`] through its own layer.
/// Without one, `apps` are every detected manifest and a file's app is the one whose root
/// most specifically contains it.
pub(crate) fn path_apps(
    config: Option<&Config>,
    apps: &[crate::apps::App],
    layers: &BTreeMap<&str, Option<&str>>,
    references: &Projection,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Value> {
    let mut out = serde_json::Map::new();
    let scope = config.map(|config| AppScope::new(config, apps));
    for module in references.data["modules"]
        .as_array()
        .context("store_unavailable: reference modules absent")?
    {
        check()?;
        let path = module["identity"]["path"]
            .as_str()
            .context("store_unavailable: module path absent")?;
        let app = match &scope {
            Some(scope) => scope.file(path, layers.get(path).copied().flatten()),
            None => crate::apps::containing(apps, path),
        };
        out.insert(
            path.to_owned(),
            json!(app.map(|index| crate::apps::group_text(&apps[index]))),
        );
    }
    Ok(Value::Object(out))
}

/// The apps detected without a rules file: every manifest that detects one (#837), and every
/// nested app candidate (#1569), which no rules file absorbs.
pub(crate) fn unruled_apps(
    candidates: &crate::apps::Candidates,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<crate::apps::App>> {
    Ok(crate::apps::detect(candidates, &mut |_, _| Ok(false), &[], check)?.apps)
}

/// The apps `config` detects among `candidates` (#783, #1569): the nested app candidates its
/// rules files do not absorb, decided outside in, and every other manifest that is not in a
/// nested app and that no hidden layer of the root file selects. A nested app whose own file
/// authors apps (#1569, slice 4) is replaced by them. The root file's patterns are matched,
/// lazily and charged, only against the manifests it governs.
pub(super) fn detect_under(
    config: &Config,
    candidates: &crate::apps::Candidates,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<crate::apps::Detected> {
    let active = activate(config, candidates, check)?;
    let mut hidden = RootHidden::new(config, candidates);
    let mut detected = crate::apps::detect_active(
        candidates,
        &active,
        &mut |path, check| hidden.test(path, check),
        check,
    )?;
    detected.apps = scoped_apps(config, detected.apps);
    Ok(detected)
}

/// The nested apps `config` leaves active among `candidates` (#1569), decided outside in as
/// [`detect_under`] decides them, with a nested file's authored apps in place of its detected
/// one. No manifest but the candidates' is judged.
pub(super) fn nested_under(
    config: &Config,
    candidates: &crate::apps::Candidates,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<crate::apps::App>> {
    let active = activate(config, candidates, check)?;
    let apps = candidates
        .nested
        .iter()
        .zip(active)
        .filter(|(_, active)| *active)
        .map(|(candidate, _)| candidate.app.clone())
        .collect();
    Ok(scoped_apps(config, apps))
}

/// The root of a nested app candidate.
pub(super) fn candidate_root(candidate: &crate::apps::NestedCandidate) -> &str {
    candidate.app.roots.first().map_or(".", String::as_str)
}

/// Which nested app candidates are active (#1569), outside in. The rules file that governs
/// the directory above a candidate absorbs it when one of its authored roots is at or above
/// the candidate's root, or one of its hidden layers selects the candidate's manifest: the
/// root file, or (slice 4) the file of the innermost active nested app above it. A nested
/// app with no file of its own absorbs nothing. A nested app whose file this bundle did not
/// read keeps its implicit layer.
pub(super) fn activate(
    config: &Config,
    candidates: &crate::apps::Candidates,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<bool>> {
    let mut active = vec![false; candidates.nested.len()];
    for (at, candidate) in candidates.nested.iter().enumerate() {
        check()?;
        let root = candidate_root(candidate);
        let manifest = candidates.manifests[candidate.manifest].0.as_str();
        let absorbed = match crate::apps::active_enclosing(candidates, &active, candidate.within) {
            None => FileHidden::new(config, ".").absorbs(root, manifest, check)?,
            Some(outer) => match config.nested_file(candidate_root(&candidates.nested[outer])) {
                Some(file) => FileHidden::new(&file.config, &file.root)
                    .absorbs(root, manifest, check)
                    .map_err(|e| relocate(&file.path, e))?,
                None => false,
            },
        };
        active[at] = !absorbed;
    }
    Ok(active)
}

/// `apps` with each nested app whose own rules file authors apps (#1569, slice 4) replaced by
/// those apps, in name order: they are its scope's apps, named `<root>:<name>`, their roots
/// checkout-relative.
pub(super) fn scoped_apps(config: &Config, apps: Vec<crate::apps::App>) -> Vec<crate::apps::App> {
    if config.nested_files().is_empty() {
        return apps;
    }
    let mut scoped = Vec::with_capacity(apps.len());
    for app in apps {
        let file = app
            .nested_root()
            .filter(|_| app.source == crate::apps::AppSource::Manifest)
            .and_then(|root| config.nested_file(root))
            .filter(|file| !file.config.apps.is_empty());
        let Some(file) = file else {
            scoped.push(app);
            continue;
        };
        for authored in &file.config.apps {
            let mut app = crate::apps::App::authored(
                file.report(&authored.name),
                authored
                    .roots
                    .iter()
                    .map(|(root, _)| join(&file.root, root))
                    .collect(),
            );
            app.scope = Some(file.root.clone());
            scoped.push(app);
        }
    }
    scoped
}

/// Whether the root file hides a manifest (#783), matched when asked and charged per
/// manifest.
struct RootHidden<'a> {
    config: &'a Config,
    matcher: LayerMatcher<'a>,
    work: Work,
    patterns: usize,
}

impl<'a> RootHidden<'a> {
    fn new(config: &'a Config, candidates: &crate::apps::Candidates) -> Self {
        Self {
            config,
            matcher: LayerMatcher::new(config),
            work: Work::new(work::rules_limit(candidates.manifests.len(), 0)),
            patterns: config
                .layers
                .values()
                .map(|layer| layer.patterns.len())
                .sum(),
        }
    }

    fn test(&mut self, path: &str, check: &mut dyn FnMut() -> Result<()>) -> Result<bool> {
        ensure!(
            self.work.charge(self.patterns),
            "bounded_work: layer assignment pattern budget"
        );
        let mut check = check;
        let layer = self.matcher.select(path, &mut self.work, &mut check)?;
        Ok(layer.is_some_and(|layer| hidden_layer(self.config, layer)))
    }
}

/// Whether one rules file, the root file (`root` is `.`) or a nested app's, absorbs a nested
/// app candidate (#794, #783, #1569).
pub(super) struct FileHidden<'a> {
    file: &'a Config,
    root: &'a str,
}

impl<'a> FileHidden<'a> {
    pub(super) fn new(file: &'a Config, root: &'a str) -> Self {
        Self { file, root }
    }

    /// Whether the file absorbs the candidate at `candidate` with the manifest `manifest`:
    /// an authored root of the file is at or above it, or a hidden layer of the file selects
    /// the manifest. Errors are located in the file's own text.
    pub(super) fn absorbs(
        &self,
        candidate: &str,
        manifest: &str,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        let authored = self.file.apps.iter().any(|app| {
            app.roots
                .iter()
                .any(|(root, _)| crate::apps::depth(&join(self.root, root), candidate).is_some())
        });
        if authored {
            return Ok(true);
        }
        let relative = if self.root == "." {
            manifest
        } else {
            match manifest
                .strip_prefix(self.root)
                .and_then(|rest| rest.strip_prefix('/'))
            {
                Some(relative) => relative,
                None => return Ok(false),
            }
        };
        let patterns: usize = self
            .file
            .layers
            .values()
            .map(|layer| layer.patterns.len())
            .sum();
        let mut work = Work::new(work::rules_limit(1, 0));
        ensure!(
            work.charge(patterns),
            "bounded_work: layer assignment pattern budget"
        );
        let layer = LayerMatcher::new(self.file).select(relative, &mut work, check)?;
        Ok(layer.is_some_and(|layer| hidden_layer(self.file, layer)))
    }
}

/// The scopes of the nested apps (#1569): every indexed file is governed by the rules file of
/// the innermost nested app whose root holds it, else by the root rules file. A path's scope
/// is found by keyed lookups of its ancestor directories.
#[derive(Default)]
pub(crate) struct Scopes {
    roots: BTreeSet<String>,
}

impl Scopes {
    /// The scopes of the nested apps among `apps`.
    pub(crate) fn new(apps: &[crate::apps::App]) -> Self {
        Self {
            roots: apps
                .iter()
                .filter_map(|app| app.nested_root().map(str::to_owned))
                .collect(),
        }
    }

    /// Whether the checkout has no nested app.
    pub(crate) fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// The root of the innermost nested scope that holds `path`, which is also the name of
    /// its implicit layer when it has no rules file; `None` for a path the root rules file
    /// governs.
    pub(crate) fn nested<'p>(
        &self,
        path: &'p str,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<&'p str>> {
        if self.roots.is_empty() {
            return Ok(None);
        }
        for dir in crate::apps::ancestors(path) {
            check()?;
            ensure!(work.charge(1), "bounded_work: rules scope lookup");
            if self.roots.contains(dir) {
                return Ok(Some(dir));
            }
        }
        Ok(None)
    }
}

/// Resolve authored hidden membership for the explicit workbench metrics population.
/// Uses the same exact-match, specificity and ambiguity rules as architecture policy, in each
/// path's own scope (#1569): a path of a nested app is matched only against its own file's
/// layers, relative to its root, and one with an implicit layer is never hidden; the root
/// file's patterns judge only the root scope.
pub(crate) fn hidden_layer_paths(
    config: &Config,
    paths: &[&str],
    check: &mut impl FnMut() -> Result<()>,
) -> Result<BTreeSet<String>> {
    let mut work = Work::new(work::rules_limit(paths.len(), 0));
    ensure!(
        work.charge(paths.len().saturating_mul(config.pattern_count())),
        "bounded_work: layer assignment pattern budget"
    );
    let mut relations = BTreeMap::new();
    let mut hidden = BTreeSet::new();
    for path in paths {
        check()?;
        let is_hidden = match config.nested_scope_of(path) {
            None => select_layer(config, &mut relations, path, &mut work, check)?
                .is_some_and(|layer| hidden_layer(config, layer)),
            Some(root) => match config.nested_file(root) {
                None => false,
                Some(file) => {
                    let relative = file.relative(path).unwrap_or(path);
                    select_in(file, &mut relations, relative, &mut work, check)
                        .map_err(|e| relocate(&file.path, e))?
                        .is_some_and(|layer| hidden_layer(&file.config, layer))
                }
            },
        };
        if is_hidden {
            hidden.insert((*path).to_owned());
        }
    }
    Ok(hidden)
}

/// Whether `layer` is authored `display = "hidden"`: tooling, test harnesses and fixtures.
pub(crate) fn hidden_layer(config: &Config, layer: &str) -> bool {
    config
        .layer_of(layer)
        .is_some_and(|layer| layer.layer.display.as_deref() == Some("hidden"))
}

pub(super) struct LayerMatcher<'a> {
    config: &'a Config,
    pub(super) relations: BTreeMap<(&'a str, &'a str), glob_language::Relation>,
    /// The nested apps' scopes (#1569), which [`LayerMatcher::assign`] reads.
    scopes: Scopes,
}
impl<'a> LayerMatcher<'a> {
    /// A matcher of the rules file's own layers over every path.
    pub(super) fn new(config: &'a Config) -> Self {
        Self {
            config,
            relations: BTreeMap::new(),
            scopes: Scopes::default(),
        }
    }

    /// A matcher that also knows the nested apps among `apps` (#1569).
    pub(super) fn scoped(config: &'a Config, apps: &[crate::apps::App]) -> Self {
        Self {
            scopes: Scopes::new(apps),
            ..Self::new(config)
        }
    }

    /// The layer that governs `path` (#1569), by reported name: under a nested app's root, a
    /// layer of that app's own rules file (slice 4), matched relative to the root, or without
    /// one its implicit layer, named by its root, whatever the root file's patterns match
    /// there; elsewhere the layer [`LayerMatcher::select`] matches.
    pub(super) fn assign<'p>(
        &mut self,
        path: &'p str,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<&'p str>>
    where
        'a: 'p,
    {
        if let Some(root) = self.scopes.nested(path, work, check)? {
            let Some(file) = self.config.nested_file(root) else {
                return Ok(Some(root));
            };
            let relative = file.relative(path).unwrap_or(path);
            let local = select_in(file, &mut self.relations, relative, work, check)
                .map_err(|e| relocate(&file.path, e))?;
            return Ok(local.map(|local| file.reported[local].as_str()));
        }
        self.select(path, work, check)
    }

    pub(super) fn select(
        &mut self,
        path: &str,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<&'a str>> {
        select_layer(self.config, &mut self.relations, path, work, check)
    }
}

/// [`select_layer`] among a nested file's own layers, by local name.
fn select_in<'a>(
    file: &'a NestedFile,
    relations: &mut BTreeMap<(&'a str, &'a str), glob_language::Relation>,
    path: &str,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Option<&'a str>> {
    select_layer(&file.config, relations, path, work, check)
}

/// The one most specific layer of `config`'s own whose patterns match `path`, or a located
/// `ambiguity` error.
fn select_layer<'a>(
    config: &'a Config,
    relations: &mut BTreeMap<(&'a str, &'a str), glob_language::Relation>,
    path: &str,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Option<&'a str>> {
    {
        let mut matching = Vec::new();
        for (name, layer) in &config.layers {
            for pattern in &layer.patterns {
                check()?;
                if pattern.matcher.is_match(path) {
                    matching.push((name.as_str(), layer, pattern));
                }
            }
        }
        let exact = matching
            .iter()
            .any(|(_, _, p)| !p.text.contains(['*', '?']));
        if exact {
            matching.retain(|(_, _, p)| !p.text.contains(['*', '?']));
        }
        let Some(first) = matching.first() else {
            return Ok(None);
        };
        if matching.iter().all(|(name, _, _)| *name == first.0) {
            return Ok(Some(first.0));
        }
        let mut dominated = vec![false; matching.len()];
        for i in 0..matching.len() {
            if exact {
                break;
            }
            for j in i + 1..matching.len() {
                check()?;
                ensure!(work.charge(1), "bounded_work: layer specificity comparison");
                let (a, b) = (matching[i].2.text.as_str(), matching[j].2.text.as_str());
                let (key, reverse) = if a <= b {
                    ((a, b), false)
                } else {
                    ((b, a), true)
                };
                let relation = if a == b {
                    glob_language::Relation::Equivalent
                } else if let Some(relation) = relations.get(&key) {
                    *relation
                } else {
                    let relation = glob_language::relation(key.0, key.1, work, check)?;
                    relations.insert(key, relation);
                    relation
                };
                use glob_language::Relation::*;
                match (relation, reverse) {
                    (StrictSubset, false) | (StrictSuperset, true) => dominated[j] = true,
                    (StrictSuperset, false) | (StrictSubset, true) => dominated[i] = true,
                    _ => {}
                }
            }
        }
        let mut remaining: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for ((name, _, pattern), dominated) in matching.iter().zip(dominated) {
            if !dominated {
                remaining.entry(name).or_default().push(&pattern.text);
            }
        }
        let (name, _) = remaining
            .first_key_value()
            .expect("strict inclusion has a minimum");
        if remaining.len() == 1 {
            return Ok(Some(name));
        }
        let tied = remaining
            .iter()
            .map(|(name, patterns)| format!("{name} ({})", patterns.join(", ")))
            .collect::<Vec<_>>()
            .join("; ");
        Err(error(
            &config.text,
            config.layers[*name].span.clone(),
            "ambiguity",
            "token",
            format!("path {path} matches equally specific layers: {tied}"),
        ))
    }
}

/// Which apps of the effective inventory each layer belongs to (#784, #794). A rules file's
/// layers belong to the apps of its own scope: the root file's to the apps of the root
/// scope, a nested file's (#1569, slice 4) to its nested app's. A nested app with no file of
/// its own has one implicit layer, named by its root.
pub(crate) struct AppScope<'a> {
    config: &'a Config,
    apps: &'a [crate::apps::App],
    index: std::borrow::Cow<'a, AppIndex>,
}

/// What [`AppScope`] looks up in an app inventory, built once per inventory (#1569).
#[derive(Clone, Debug, Default)]
pub(crate) struct AppIndex {
    /// The apps of the root scope: every app but the nested ones.
    own: Vec<usize>,
    /// Each nested scope's apps by its root.
    scoped: BTreeMap<String, Vec<usize>>,
    /// Each nested app with no rules file of its own by its root, its implicit layer's name.
    implicit: BTreeMap<String, usize>,
}

impl AppIndex {
    pub(crate) fn new(config: Option<&Config>, apps: &[crate::apps::App]) -> Self {
        let mut index = Self::default();
        for (at, app) in apps.iter().enumerate() {
            match app.nested_root() {
                Some(root) => {
                    index.scoped.entry(root.to_owned()).or_default().push(at);
                    if config.is_none_or(|config| config.nested_file(root).is_none()) {
                        index.implicit.insert(root.to_owned(), at);
                    }
                }
                None => index.own.push(at),
            }
        }
        index
    }

    /// The root of the innermost nested scope that holds `path`; `None` for the root scope.
    fn scope_of<'p>(&self, path: &'p str) -> Option<&'p str> {
        if self.scoped.is_empty() {
            return None;
        }
        crate::apps::ancestors(path).find(|dir| self.scoped.contains_key(*dir))
    }

    /// The apps of the scope at `root`; `None` is the root scope.
    fn apps_of(&self, root: Option<&str>) -> &[usize] {
        match root {
            None => &self.own,
            Some(root) => self.scoped.get(root).map_or(&[], Vec::as_slice),
        }
    }
}

impl<'a> AppScope<'a> {
    pub(crate) fn new(config: &'a Config, apps: &'a [crate::apps::App]) -> Self {
        Self {
            config,
            apps,
            index: std::borrow::Cow::Owned(AppIndex::new(Some(config), apps)),
        }
    }

    /// The scope over an inventory whose `index` is already built.
    pub(crate) fn indexed(
        config: &'a Config,
        apps: &'a [crate::apps::App],
        index: &'a AppIndex,
    ) -> Self {
        Self {
            config,
            apps,
            index: std::borrow::Cow::Borrowed(index),
        }
    }

    /// The name the rules file of app `at`'s scope gives it: an app a nested file authors is
    /// reported as `<root>:<name>` (#1569, slice 4); every other app's name is its own.
    fn local(&self, at: usize) -> &str {
        let app = &self.apps[at];
        match app.nested_root() {
            Some(root) if app.source == crate::apps::AppSource::Override => app
                .name
                .strip_prefix(root)
                .and_then(|rest| rest.strip_prefix(':'))
                .unwrap_or(&app.name),
            _ => &app.name,
        }
    }

    /// The first app of the scope at `root` that its rules file names `name`.
    fn named_in(&self, root: Option<&str>, name: &str) -> Option<usize> {
        self.index
            .apps_of(root)
            .iter()
            .copied()
            .find(|&at| self.local(at) == name)
    }

    /// The apps a `may_use` key of the file of the scope at `root` names (#1569): its apps
    /// by local name, and every app of the checkout by reported name.
    fn used(&self, root: Option<&str>, key: &str) -> BTreeSet<usize> {
        self.index
            .apps_of(root)
            .iter()
            .copied()
            .filter(|&at| self.local(at) == key)
            .chain(
                self.apps
                    .iter()
                    .enumerate()
                    .filter(|(_, app)| app.name == key)
                    .map(|(at, _)| at),
            )
            .collect()
    }

    /// The reported name of layer `listed` of app `at`, as its own file names it: a nested
    /// file's layers are `<root>:<name>`; an implicit layer is named by its root.
    fn reported_layer(&self, at: usize, listed: &str) -> String {
        match self.apps[at]
            .nested_root()
            .and_then(|root| self.config.nested_file(root))
        {
            Some(file) => file.report(listed),
            None => listed.to_owned(),
        }
    }

    /// The nested app whose implicit layer is `name` (#1569). A layer a rules file declares
    /// is never one: a root-file layer of that name is an `ambiguity` error.
    fn implicit(&self, name: &str) -> Option<usize> {
        if self.index.implicit.is_empty() || self.config.layer_of(name).is_some() {
            return None;
        }
        self.index.implicit.get(name).copied()
    }

    /// The scope a layer belongs to: `None` for the root file's, a nested app's root for
    /// its implicit layer or its own file's layers (#1569).
    fn layer_scope(&self, name: &str) -> Option<&str> {
        if let Some(at) = self.implicit(name) {
            return self.apps[at].nested_root();
        }
        self.config.layer_of(name).and_then(|layer| layer.scope())
    }

    /// Whether `path` is in a nested app's scope (#1569), with or without a layer.
    pub(crate) fn nested_path(&self, path: &str) -> bool {
        self.index.scope_of(path).is_some()
    }

    /// The root of the nested scope that holds `path`; `None` for the root scope (#1569).
    pub(crate) fn scope_root<'p>(&self, path: &'p str) -> Option<&'p str> {
        self.index.scope_of(path)
    }

    /// The reported name of the app the file of the scope at `root` names `local`, or
    /// `local` when no app of that scope has it.
    pub(super) fn reported_app(&self, root: Option<&str>, local: &str) -> String {
        self.named_in(root, local)
            .map_or_else(|| local.to_owned(), |at| self.apps[at].name.clone())
    }

    /// Whether the rules file that governs `path` declares layers: an implicit layer is one;
    /// a file with none makes no `$layers` row.
    pub(crate) fn layered(&self, path: &str) -> bool {
        match self.index.scope_of(path) {
            None => !self.config.layers.is_empty(),
            Some(root) => self
                .config
                .nested_file(root)
                .is_none_or(|file| !file.config.layers.is_empty()),
        }
    }

    /// The apps of layer `name`: an ordered layer's one app, or a shared layer's list, among
    /// the apps of its file's scope; a nested app's implicit layer is its own.
    pub(crate) fn layer(&self, name: &str) -> BTreeSet<usize> {
        if let Some(app) = self.implicit(name) {
            return BTreeSet::from([app]);
        }
        let Some(found) = self.config.layer_of(name) else {
            return BTreeSet::new();
        };
        let root = found.scope();
        let own = self.index.apps_of(root);
        let layer = found.layer;
        if layer.order.is_some() {
            return match &layer.app {
                Some((app, _)) => self.named_in(root, app).into_iter().collect(),
                None if own.len() == 1 => BTreeSet::from([own[0]]),
                None => BTreeSet::new(),
            };
        }
        match &layer.apps {
            Some(apps) => apps
                .iter()
                .filter_map(|(app, _)| self.named_in(root, app))
                .collect(),
            None => own.iter().copied().collect(),
        }
    }

    /// The name of the app at `index`, as returned by [`AppScope::file`].
    pub(crate) fn name(&self, index: usize) -> Option<&str> {
        self.apps.get(index).map(|app| app.name.as_str())
    }

    /// Whether layers `a` and `b` can be compared: only layers of one rules file, always with
    /// fewer than two apps in its scope. A nested app's implicit layer (#1569) shares no app
    /// with any other layer, and no two files' layers share an app.
    pub(crate) fn share(&self, a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        if self.implicit(a).is_some() || self.implicit(b).is_some() {
            return false;
        }
        let scope = self.layer_scope(a);
        if scope != self.layer_scope(b) {
            return false;
        }
        self.index.apps_of(scope).len() < 2 || !self.layer(a).is_disjoint(&self.layer(b))
    }

    /// A reference from layer `a` into layer `b` of an app it shares none with (#1131):
    /// `None` when no app of `a` declares `may_use` of an app of `b`; otherwise whether one of
    /// those declarations lists `b`. An app's `may_use` is in the file of its own scope, and
    /// its layers are named as the used app's own file names them (#1569, slice 4).
    pub(crate) fn declared_use(&self, a: &str, b: &str) -> Option<bool> {
        let targets = self.layer(b);
        let mut declared = false;
        for source in self.layer(a) {
            let root = self.apps[source].nested_root();
            let file = match root {
                None => self.config,
                Some(root) => match self.config.nested_file(root) {
                    Some(file) => &file.config,
                    // An implicit layer's app has no file to declare `may_use` in.
                    None => continue,
                },
            };
            let local = self.local(source);
            let Some(authored) = file.apps.iter().find(|app| app.name == local) else {
                continue;
            };
            for used in &authored.may_use {
                let used_apps = self.used(root, &used.app);
                let Some(&target) = used_apps.first().filter(|_| used_apps.len() == 1) else {
                    continue;
                };
                if !targets.contains(&target) {
                    continue;
                }
                declared = true;
                if used
                    .layers
                    .iter()
                    .any(|(layer, _)| self.reported_layer(target, layer) == b)
                {
                    return Some(true);
                }
            }
        }
        declared.then_some(false)
    }

    /// The app of `path`: the one app of its `layer`, otherwise the app of its scope whose
    /// root contains it. A file of a nested scope outside every root of its apps is in none.
    pub(crate) fn file(&self, path: &str, layer: Option<&str>) -> Option<usize> {
        if self.apps.is_empty() {
            return None;
        }
        if let Some(layer) = layer {
            let apps = self.layer(layer);
            if apps.len() == 1 {
                return apps.into_iter().next();
            }
        }
        match self.index.scope_of(path) {
            None => crate::apps::containing(self.apps, path),
            Some(root) => {
                let mut best: Option<(usize, usize)> = None;
                for &at in self.index.apps_of(Some(root)) {
                    for app_root in &self.apps[at].roots {
                        let Some(depth) = crate::apps::depth(app_root, path) else {
                            continue;
                        };
                        if best.is_none_or(|(_, deepest)| depth > deepest) {
                            best = Some((at, depth));
                        }
                    }
                }
                best.map(|(at, _)| at)
            }
        }
    }

    /// The one app a rule row counts under; `None` is "no app" (#784). A `$layers` row between
    /// two layers belongs to their single common app. Every other row follows its target file,
    /// through the row's source layer or, when that is null, the file's own assigned layer.
    pub(crate) fn bucket(
        &self,
        assignments: &BTreeMap<&str, Option<&str>>,
        row: &Value,
    ) -> Option<usize> {
        self.bucket_with(|path| assignments.get(path).copied().flatten(), row)
    }

    /// [`AppScope::bucket`] with each file's assigned layer from `layer_of`.
    fn bucket_with<'l>(
        &self,
        layer_of: impl Fn(&str) -> Option<&'l str>,
        row: &'l Value,
    ) -> Option<usize> {
        if self.apps.is_empty() {
            return None;
        }
        let source = row["sourceLayer"].as_str();
        if row["rule"] == "$layers"
            && let (Some(source), Some(destination)) = (source, row["destinationLayer"].as_str())
        {
            let (from, to) = (self.layer(source), self.layer(destination));
            let mut common = from.intersection(&to).copied();
            return match (common.next(), common.next()) {
                (Some(app), None) => Some(app),
                _ => None,
            };
        }
        let path = row["target"]["path"].as_str()?;
        let layer = source.or_else(|| layer_of(path));
        self.file(path, layer)
    }
}

impl Config {
    /// Every layer the checker assigns, by reported name in name order: the root file's,
    /// each nested app's own file's (#1569, slice 4), and each other nested app's implicit
    /// layer, named by its root. A layer's ordinal is its position here.
    pub(super) fn effective_layers<'n>(&'n self, apps: &'n [crate::apps::App]) -> Vec<&'n str> {
        let scopes: BTreeSet<&str> = apps.iter().filter_map(|app| app.nested_root()).collect();
        let mut names: Vec<&str> = self
            .layers
            .keys()
            .map(String::as_str)
            .chain(
                self.nested
                    .layers
                    .iter()
                    .filter(|(_, (at, _))| scopes.contains(self.nested.files[*at].root.as_str()))
                    .map(|(name, _)| name.as_str()),
            )
            .chain(
                scopes
                    .iter()
                    .copied()
                    .filter(|root| self.nested_file(root).is_none()),
            )
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Checker layer entries and their complete served-app inventories, nested apps'
    /// implicit layers included (#1569).
    pub(crate) fn architecture_layers(
        &self,
        apps: &[crate::apps::App],
    ) -> Vec<(String, Vec<usize>)> {
        let scope = AppScope::new(self, apps);
        self.effective_layers(apps)
            .into_iter()
            .map(|name| (name.to_owned(), scope.layer(name).into_iter().collect()))
            .collect()
    }

    /// Only positively allowed pairs whose source layer ordinal `sources` admits, using the
    /// authoritative `$layers` predicate. Each candidate pair, allowed or not, is charged to
    /// `work`; past its limit the call fails `bounded_work`.
    pub(crate) fn architecture_dependencies(
        &self,
        apps: &[crate::apps::App],
        sources: impl Fn(usize) -> bool,
        work: &mut crate::references::work::Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Vec<(usize, usize)>> {
        let scope = AppScope::new(self, apps);
        let layers = self.effective_layers(apps);
        let mut pairs = Vec::new();
        for (source, name) in layers.iter().enumerate() {
            if !sources(source) {
                continue;
            }
            for (destination, other) in layers.iter().enumerate() {
                check()?;
                anyhow::ensure!(work.charge(1), "bounded_work: configured dependency rows");
                if super::evaluate::layer_verdict(self, &scope, name, other).0 == "conforms" {
                    pairs.push((source, destination));
                }
            }
        }
        Ok(pairs)
    }
}

/// Each file's app (#851), as the rules check, `groupBy:"package"` and the Architecture
/// summary assign it: through its layer with a rules file ([`AppScope::file`]), by the most
/// specific root without one. It owns its layer map, so a read keeps it past its evaluation.
pub(crate) struct AppAssignment<'a> {
    config: Option<&'a Config>,
    apps: Vec<crate::apps::App>,
    layers: BTreeMap<String, Option<String>>,
    /// The inventory's lookups, built once for every file and row it assigns.
    index: AppIndex,
}

impl<'a> AppAssignment<'a> {
    /// The assignment from an evaluation's layer map. Without a config every file goes by root.
    pub(crate) fn new(
        config: Option<&'a Config>,
        apps: Vec<crate::apps::App>,
        layers: &BTreeMap<&str, Option<&str>>,
    ) -> Self {
        let layers = layers
            .iter()
            .map(|(path, layer)| ((*path).to_owned(), layer.map(str::to_owned)))
            .collect();
        Self {
            config,
            index: AppIndex::new(config, &apps),
            apps,
            layers,
        }
    }

    /// The assignment from layers an evaluation already assigned (#1562).
    pub(crate) fn of(
        config: Option<&'a Config>,
        apps: Vec<crate::apps::App>,
        layers: BTreeMap<String, Option<String>>,
    ) -> Self {
        Self {
            config,
            index: AppIndex::new(config, &apps),
            apps,
            layers,
        }
    }

    /// The assignment of exactly `paths`, each matched to its layer as evaluation matches it.
    pub(crate) fn for_paths(
        config: &'a Config,
        apps: Vec<crate::apps::App>,
        paths: &[&str],
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let mut work = Work::new(work::rules_limit(paths.len(), 0));
        let patterns = config.pattern_count();
        ensure!(
            work.charge(paths.len().saturating_mul(patterns)),
            "bounded_work: layer assignment pattern budget"
        );
        let mut matcher = LayerMatcher::scoped(config, &apps);
        let mut layers = BTreeMap::new();
        for path in paths {
            check()?;
            let layer = matcher.assign(path, &mut work, check)?;
            layers.insert((*path).to_owned(), layer.map(str::to_owned));
        }
        Ok(Self {
            config: Some(config),
            index: AppIndex::new(Some(config), &apps),
            apps,
            layers,
        })
    }

    /// The effective app inventory, in inventory order.
    pub(crate) fn apps(&self) -> &[crate::apps::App] {
        &self.apps
    }

    fn layer(&self, path: &str) -> Option<&str> {
        self.layers.get(path).and_then(|layer| layer.as_deref())
    }

    /// The index of the app `path` belongs to; `None` is no app.
    pub(crate) fn file(&self, path: &str) -> Option<usize> {
        match self.config {
            Some(config) => {
                AppScope::indexed(config, &self.apps, &self.index).file(path, self.layer(path))
            }
            None => crate::apps::containing(&self.apps, path),
        }
    }

    /// Whether `path`'s language counts toward its app's `languages` (#909): not when its
    /// layer is authored hidden (tooling, test harnesses and fixtures).
    pub(crate) fn counts_language(&self, path: &str) -> bool {
        match (self.config, self.layer(path)) {
            (Some(config), Some(layer)) => !hidden_layer(config, layer),
            _ => true,
        }
    }

    /// The one app a rule row counts under (#784), as `apps[].counts` counts it.
    pub(crate) fn bucket(&self, row: &Value) -> Option<usize> {
        let config = self.config?;
        AppScope::indexed(config, &self.apps, &self.index).bucket_with(|path| self.layer(path), row)
    }

    /// The apps an `app` argument names (#851): every app whose name or manifest path is
    /// `app`. None is `not_found`.
    pub(crate) fn named(&self, app: &str) -> Result<BTreeSet<usize>> {
        let named: BTreeSet<usize> = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, candidate)| {
                candidate.name == app || candidate.manifest.as_deref() == Some(app)
            })
            .map(|(index, _)| index)
            .collect();
        ensure!(!named.is_empty(), "not_found: {UNKNOWN_APP}");
        Ok(named)
    }
}

/// The message of an `app` argument that names no app of the effective inventory (#851).
pub(crate) const UNKNOWN_APP: &str = "No app of this checkout has that name or manifest path; trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"declaration\"]} lists them";

/// Check every layer's `app` and `apps` against the effective apps (#794); the first layer in
/// name order with a problem wins. Then each `[[interfaces.wrappers]]` `app`, in written
/// order (#855).
pub(super) fn validate_apps(config: &Config, apps: &[crate::apps::App]) -> Result<()> {
    validate_implicit_layers(config, apps)?;
    // The rules file's layers and wrappers name the apps of its own scope (#1569).
    let index = AppIndex::new(Some(config), apps);
    let own: Vec<crate::apps::App> = index.own.iter().map(|&at| apps[at].clone()).collect();
    validate_layer_apps(config, &own)?;
    validate_app_uses(config, config, None, apps)?;
    validate_wrappers(config, &own)?;
    validate_exception_files(config, apps)?;
    // #1569, slice 4: each nested file's layers name the apps of its scope by their local
    // names, and its apps' `may_use` resolves as the root file's does. Errors are located in
    // the nested file; the root file's come first, then the nested files' in root order.
    let scope = AppScope::indexed(config, apps, &index);
    for file in config.nested_files() {
        let Some(scoped) = index.scoped.get(&file.root) else {
            continue;
        };
        let local: Vec<crate::apps::App> = scoped
            .iter()
            .map(|&at| {
                let mut app = apps[at].clone();
                app.name = scope.local(at).to_owned();
                app
            })
            .collect();
        validate_layer_apps(&file.config, &local)
            .and_then(|()| validate_app_uses(config, &file.config, Some(&file.root), apps))
            .map_err(|e| relocate(&file.path, e))?;
    }
    Ok(())
}

/// Where each pair exception may be written (#1569, slice 4): a `$layers` exception whose
/// source is in a nested app with its own rules file, and whose destination is under that
/// app's root, belongs in that file; every other one belongs in the root file. An exception
/// written in another file is a located `reference` error there.
fn validate_exception_files(config: &Config, apps: &[crate::apps::App]) -> Result<()> {
    if config.nested_files().is_empty() {
        return Ok(());
    }
    let index = AppIndex::new(Some(config), apps);
    let files = std::iter::once((config, None)).chain(
        config
            .nested_files()
            .iter()
            .map(|file| (&file.config, Some(file))),
    );
    for (file, nested) in files {
        for exception in &file.exceptions {
            let ExceptionKind::ModulePair {
                source,
                destination,
                span,
            } = &exception.kind
            else {
                continue;
            };
            if exception.rule != "$layers" {
                continue;
            }
            let owner = index
                .scope_of(&source.path)
                .and_then(|root| config.nested_file(root))
                .filter(|owner| owner.relative(&destination.path).is_some());
            let written = nested.map(|file| file.root.as_str());
            if owner.map(|owner| owner.root.as_str()) == written {
                continue;
            }
            let belongs = owner.map_or(super::RULES_PATH.to_owned(), |owner| owner.path.clone());
            let located = error(
                &file.text,
                span.clone(),
                "reference",
                "token",
                format!(
                    "the $layers exception for {} -> {} belongs in {belongs}",
                    source.path, destination.path
                ),
            );
            return Err(match nested {
                Some(nested) => relocate(&nested.path, located),
                None => located,
            });
        }
    }
    Ok(())
}

/// Each `[[interfaces.wrappers]]` `app` of the root file names one app of its scope (#855).
fn validate_wrappers(config: &Config, own: &[crate::apps::App]) -> Result<()> {
    for wrapper in &config.wrappers {
        let Some((name, span)) = &wrapper.app else {
            continue;
        };
        let matching = own.iter().filter(|app| app.name == *name).count();
        if matching == 1 {
            continue;
        }
        let known = own
            .iter()
            .map(|app| app.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(error(
            &config.text,
            span.clone(),
            if matching == 0 {
                "reference"
            } else {
                "ambiguity"
            },
            "token",
            if matching == 0 {
                format!(
                    "wrapper {} names app {name}, which is not detected or authored (apps: {known})",
                    wrapper.callee
                )
            } else {
                format!(
                    "wrapper {} names app {name}, which {matching} apps share",
                    wrapper.callee
                )
            },
        ));
    }
    Ok(())
}

/// A layer the rules file declares with the name of a nested app's implicit layer (#1569) is
/// a located `ambiguity` error: results name a layer by its name.
pub(super) fn validate_implicit_layers(config: &Config, apps: &[crate::apps::App]) -> Result<()> {
    for app in apps {
        let Some(root) = app.nested_root() else {
            continue;
        };
        if config.nested_file(root).is_some() {
            continue;
        }
        let Some(found) = config.layer_of(root) else {
            continue;
        };
        let Some(file) = found.nested else {
            return Err(error(
                &config.text,
                found.layer.span.clone(),
                "ambiguity",
                "token",
                format!(
                    "layer {root} has the name of nested app {}'s implicit layer; rename the layer",
                    app.name
                ),
            ));
        };
        return Err(relocate(
            &file.path,
            error(
                &file.config.text,
                found.layer.span.clone(),
                "ambiguity",
                "token",
                format!(
                    "layer {} is reported as {root}, the name of nested app {}'s implicit layer; rename the layer",
                    found.local, app.name
                ),
            ),
        ));
    }
    Ok(())
}

/// The app of each path, as rule evaluation assigns it: the one app of the path's layer,
/// otherwise the app whose root contains it (#784). Used for app-scoped interface wrappers
/// (#855).
pub(crate) fn file_apps<'p>(
    config: &Config,
    base: &RulesBase,
    paths: impl IntoIterator<Item = &'p str>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<BTreeMap<String, String>> {
    let scope = AppScope::new(config, base.apps());
    let patterns = config.pattern_count();
    let mut matcher = LayerMatcher::scoped(config, base.apps());
    let mut assigned = BTreeMap::new();
    for path in paths {
        check()?;
        // `select` charges only specificity comparisons; its scan of every pattern is charged
        // here, as the other callers precharge it.
        ensure!(
            work.charge(patterns),
            "bounded_work: layer assignment pattern budget"
        );
        let layer = matcher.assign(path, work, check)?;
        if let Some(app) = scope.file(path, layer).and_then(|at| scope.name(at)) {
            assigned.insert(path.to_owned(), app.to_owned());
        }
    }
    Ok(assigned)
}

/// Each authored app's `may_use` (#1131) in `file`, the rules file of the scope at `root`
/// (`None` is the root file), in app name order then app order: the key must name exactly one
/// app, an app of `file` by its local name or any app by its reported name (#1569), and each
/// layer listed must be a layer of that app, as that app's own file names it.
fn validate_app_uses(
    config: &Config,
    file: &Config,
    root: Option<&str>,
    apps: &[crate::apps::App],
) -> Result<()> {
    let scope = AppScope::new(config, apps);
    for authored in &file.apps {
        for used in &authored.may_use {
            let matching = scope.used(root, &used.app);
            if matching.len() != 1 {
                return Err(error(
                    &file.text,
                    used.span.clone(),
                    if matching.is_empty() {
                        "reference"
                    } else {
                        "ambiguity"
                    },
                    "token",
                    format!(
                        "app {} may_use names app {}, which {}",
                        authored.name,
                        used.app,
                        if matching.is_empty() {
                            "is not detected or authored".to_owned()
                        } else {
                            format!("{} apps share", matching.len())
                        }
                    ),
                ));
            }
            let app = *matching.first().expect("one matching app");
            for (layer, span) in &used.layers {
                // A nested app's one layer is its implicit layer (#1569); a nested file's
                // layers are named as that file names them.
                if !scope
                    .layer(&scope.reported_layer(app, layer))
                    .contains(&app)
                {
                    return Err(error(
                        &file.text,
                        span.clone(),
                        "reference",
                        "token",
                        format!(
                            "app {} may_use {} lists layer {layer}, which is not a layer of app {}",
                            authored.name, used.app, used.app
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_layer_apps(config: &Config, apps: &[crate::apps::App]) -> Result<()> {
    for (layer_name, layer) in &config.layers {
        let named: Vec<&(String, std::ops::Range<usize>)> = layer
            .app
            .iter()
            .chain(layer.apps.iter().flatten())
            .collect();
        if apps.len() >= 2 && layer.order.is_some() && layer.app.is_none() {
            return Err(error(
                &config.text,
                layer.span.clone(),
                "schema",
                "token",
                format!(
                    "layer {layer_name} must name its app: {} apps are detected",
                    apps.len()
                ),
            ));
        }
        for (name, span) in named {
            let matching: Vec<&crate::apps::App> =
                apps.iter().filter(|app| app.name == *name).collect();
            match matching.as_slice() {
                [_] => {}
                [] if apps.is_empty() => {
                    return Err(error(
                        &config.text,
                        span.clone(),
                        "reference",
                        "token",
                        format!(
                            "layer {layer_name} names app {name}, but no app is detected or authored"
                        ),
                    ));
                }
                [] => {
                    let detected = apps
                        .iter()
                        .map(|app| app.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(error(
                        &config.text,
                        span.clone(),
                        "reference",
                        "token",
                        format!(
                            "layer {layer_name} names app {name}, which is not detected or authored (apps: {detected})"
                        ),
                    ));
                }
                many => {
                    let manifests = many
                        .iter()
                        .filter_map(|app| app.manifest.as_deref())
                        .collect::<Vec<_>>()
                        .join(" and ");
                    return Err(error(
                        &config.text,
                        span.clone(),
                        "ambiguity",
                        "token",
                        format!("app {name} is detected by {manifests}"),
                    ));
                }
            }
        }
    }
    Ok(())
}
