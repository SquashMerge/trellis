//! Access rules (#1266): which sources may use an external package or the modules of a
//! layer, and whether the files of a layer may call each other.
use super::{
    COLLECTION_LIMIT, ExternalSelector, Layer, PATTERN_LIMIT, RawAccessRule, RawAccessSelector,
    error, parse::pattern,
};
use crate::references::item_path::{self, PathSelection};
use anyhow::Result;
use globset::GlobSet;
use std::collections::{BTreeMap, BTreeSet};
use toml::Spanned;

/// What an access rule selects as a destination.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum AccessSelector {
    /// One literal external package identity.
    Package(ExternalSelector),
    /// A module or item path inside one Rust package (#1270): its segments, raw identifiers
    /// without `r#`.
    Path(ExternalSelector, Vec<String>),
    /// Every proved non-standard-library package of one npm scope, such as `@tauri-apps`.
    Scope { language: String, scope: String },
    /// The native modules assigned to a layer.
    Layer(String),
    /// A server route by its exact path template, and its exact method when given (#1273).
    Endpoint {
        method: Option<String>,
        path_template: String,
    },
}

/// The methods an endpoint selector may name (#1273): a route's own method, `ANY` included.
const ENDPOINT_METHODS: [&str; 8] = [
    "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS", "ANY",
];

/// One source entry of a mode: a layer name or a source path glob.
pub(super) enum AccessSource {
    Layer(String),
    Glob(GlobSet),
}

/// `allow_only_from` or `forbid_from`.
pub(super) struct AccessMode {
    /// `allow_only_from`: a source outside the list deviates. Otherwise `forbid_from`: a
    /// source inside it deviates.
    pub(super) allow_only: bool,
    pub(super) sources: Vec<AccessSource>,
    /// The source list as written, for `rules_for` (#1376).
    pub(super) written: Vec<String>,
}

impl AccessMode {
    /// Whether the edge from the source at `path` with layer `layer` deviates.
    pub(super) fn deviates(&self, path: &str, layer: Option<&str>) -> bool {
        let listed = self.sources.iter().any(|source| match source {
            AccessSource::Layer(name) => layer == Some(name.as_str()),
            AccessSource::Glob(glob) => glob.is_match(path),
        });
        listed != self.allow_only
    }
}

/// One authored `[[access_rules]]` table.
pub(super) struct AccessRule {
    pub(super) id: String,
    /// Distinct selectors, sorted.
    pub(super) select: Vec<AccessSelector>,
    pub(super) mode: Option<AccessMode>,
    /// `within = "forbid_calls"`: calls between different files of a selected layer deviate.
    pub(super) within: bool,
    /// `declare_only_in` (#1269): the member package names, each located, that alone may
    /// declare the selected Rust packages. Its instances are declarations, never edges.
    pub(super) declare_only_in: Option<Vec<(String, std::ops::Range<usize>)>>,
    /// The reserved `$non_production` rule (#1268): a source in a `production = false`
    /// layer, which is a layer it selects, is not evaluated, so it has no instance.
    pub(super) non_production: bool,
    /// The Rust packages the rule selects only by path (#1270), each with its paths: an edge
    /// into one is an instance only through its sites under them.
    pub(super) paths: BTreeMap<ExternalSelector, PathSelection>,
}

/// The reserved rule of the `production = false` layers (#1268).
pub(super) const NON_PRODUCTION: &str = "$non_production";

/// `$non_production` (#1268): an access rule that selects every `production = false` layer
/// and allows no production source, or none when no layer has `production = false`. Its
/// sources in those layers are not evaluated.
pub(super) fn non_production(layers: &BTreeMap<String, Layer>) -> Option<AccessRule> {
    let select: Vec<AccessSelector> = layers
        .iter()
        .filter(|(_, layer)| !layer.production)
        .map(|(name, _)| AccessSelector::Layer(name.clone()))
        .collect();
    (!select.is_empty()).then(|| AccessRule {
        id: NON_PRODUCTION.to_owned(),
        select,
        mode: Some(AccessMode {
            allow_only: true,
            sources: Vec::new(),
            written: Vec::new(),
        }),
        within: false,
        declare_only_in: None,
        non_production: true,
        paths: BTreeMap::new(),
    })
}

/// The access rules by what they select, so that one edge costs one lookup.
#[derive(Default)]
pub(super) struct AccessIndex {
    layers: BTreeMap<String, Vec<usize>>,
    packages: BTreeMap<ExternalSelector, Vec<usize>>,
    scopes: BTreeMap<(String, String), Vec<usize>>,
    /// By path template: each selector's method (`None` is any) and rule (#1273).
    endpoints: BTreeMap<String, Vec<(Option<String>, usize)>>,
}

impl AccessIndex {
    pub(super) fn new(rules: &[AccessRule]) -> Self {
        let mut index = Self::default();
        // A `declare_only_in` rule (#1269) judges declarations, not edges.
        for (position, rule) in rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.declare_only_in.is_none())
        {
            for selector in &rule.select {
                let list = match selector {
                    AccessSelector::Layer(layer) => index.layers.entry(layer.clone()),
                    AccessSelector::Package(package) | AccessSelector::Path(package, _) => {
                        let list = index.packages.entry(package.clone()).or_default();
                        // A rule's several paths in one package select it once.
                        if list.last() != Some(&position) {
                            list.push(position);
                        }
                        continue;
                    }
                    AccessSelector::Scope { language, scope } => {
                        index
                            .scopes
                            .entry((language.clone(), scope.clone()))
                            .or_default()
                            .push(position);
                        continue;
                    }
                    AccessSelector::Endpoint {
                        method,
                        path_template,
                    } => {
                        index
                            .endpoints
                            .entry(path_template.clone())
                            .or_default()
                            .push((method.clone(), position));
                        continue;
                    }
                };
                list.or_default().push(position);
            }
        }
        index
    }

    /// The positions of the rules that select a destination: an external package `external`,
    /// else a module of the layer `layer`.
    pub(super) fn matching(
        &self,
        external: Option<&ExternalSelector>,
        layer: Option<&str>,
    ) -> BTreeSet<usize> {
        let mut matched = BTreeSet::new();
        match external {
            Some(package) => {
                matched.extend(self.packages.get(package).into_iter().flatten());
                if !package.stdlib
                    && let Some((scope, _)) = package.package.split_once('/')
                    && scope.starts_with('@')
                {
                    matched.extend(
                        self.scopes
                            .get(&(package.language.clone(), scope.to_owned()))
                            .into_iter()
                            .flatten(),
                    );
                }
            }
            None => {
                if let Some(layer) = layer {
                    matched.extend(self.layers.get(layer).into_iter().flatten());
                }
            }
        }
        matched
    }

    /// Whether any rule selects an endpoint (#1273).
    pub(super) fn selects_endpoints(&self) -> bool {
        !self.endpoints.is_empty()
    }

    /// How many endpoint selectors there are (#1273): each one is charged per client call.
    pub(super) fn endpoint_selectors(&self) -> usize {
        self.endpoints.values().map(Vec::len).sum()
    }

    /// The positions of the rules that select the route `(method, path_template)` (#1273):
    /// the template exactly, and the method exactly when the selector names one.
    pub(super) fn matching_endpoint(&self, method: &str, path_template: &str) -> BTreeSet<usize> {
        self.endpoints
            .get(path_template)
            .into_iter()
            .flatten()
            .filter(|(selected, _)| selected.as_deref().is_none_or(|m| m == method))
            .map(|(_, position)| *position)
            .collect()
    }
}

/// Whether an npm scope is `@` and one valid scope name, with no `/`.
fn valid_scope(scope: &str) -> bool {
    scope.starts_with('@')
        && !scope.contains('/')
        && crate::references::external::valid_package(
            "javascript",
            &format!("{scope}/package"),
            false,
        )
}

/// Whether a source entry is a path glob: it has `/`, `*` or `?`. Any other entry names a
/// layer.
fn is_glob(entry: &str) -> bool {
    entry.contains(['/', '*', '?'])
}

/// The `[[access_rules]]` entries, after `[[rules]]`: their IDs join `ids`, the one ID set.
pub(super) fn parse_access_rules(
    text: &str,
    raw: Vec<Spanned<RawAccessRule>>,
    layers: &BTreeMap<String, Layer>,
    ids: &mut BTreeSet<String>,
    patterns: &mut usize,
) -> Result<Vec<AccessRule>> {
    raw.into_iter()
        .map(|rule| parse_access_rule(text, rule, layers, ids, patterns))
        .collect()
}

fn parse_access_rule(
    text: &str,
    raw: Spanned<RawAccessRule>,
    layers: &BTreeMap<String, Layer>,
    ids: &mut BTreeSet<String>,
    patterns: &mut usize,
) -> Result<AccessRule> {
    let span = raw.span();
    let RawAccessRule {
        id,
        select,
        allow_only_from,
        forbid_from,
        within,
        declare_only_in,
        reason,
    } = raw.into_inner();
    let schema =
        |span: std::ops::Range<usize>, message: &str| error(text, span, "schema", "token", message);
    // #1263: one ID set covers `[[rules]]` and `[[access_rules]]`.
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
    let Some(select) = select else {
        return Err(schema(span, "an access rule requires select"));
    };
    let select_span = select.span();
    let select = select.into_inner();
    if select.is_empty() {
        return Err(schema(select_span, "access rule select must not be empty"));
    }
    if select.len() > COLLECTION_LIMIT {
        return Err(error(
            text,
            select[COLLECTION_LIMIT].span(),
            "too_large",
            "token",
            "access rule select exceeds 1024 entries",
        ));
    }
    let mut selected = BTreeSet::new();
    for selector in &select {
        selected.insert(parse_selector(text, selector, layers, patterns)?);
    }
    // #1270: a path selects sites, and a declaration has none.
    if declare_only_in.is_some()
        && let Some(path) = select
            .iter()
            .find_map(|selector| selector.get_ref().path.as_ref())
    {
        return Err(error(
            text,
            path.span(),
            "selector",
            "token",
            "path is not accepted in a declare_only_in rule",
        ));
    }
    if let (Some(_), Some(forbid)) = (&allow_only_from, &forbid_from) {
        return Err(schema(
            forbid.span(),
            "an access rule has at most one of allow_only_from and forbid_from",
        ));
    }
    if let Some(declare) = &declare_only_in
        && (allow_only_from.is_some() || forbid_from.is_some() || within.is_some())
    {
        return Err(schema(
            declare.span(),
            "declare_only_in is an access rule's only mode",
        ));
    }
    if let Some(within) = &within
        && within.get_ref() != "forbid_calls"
    {
        return Err(schema(within.span(), "within must be \"forbid_calls\""));
    }
    let (mode, allow_only) = match (allow_only_from, forbid_from) {
        (Some(list), None) => (Some(list), true),
        (None, Some(list)) => (Some(list), false),
        _ => (None, false),
    };
    if mode.is_none() && within.is_none() && declare_only_in.is_none() {
        return Err(schema(
            span,
            "an access rule requires allow_only_from, forbid_from, declare_only_in or within",
        ));
    }
    let declare_only_in = declare_only_in
        .map(|list| declared_members(text, list, &selected))
        .transpose()?;
    if let Some(within) = &within
        && selected
            .iter()
            .any(|selector| !matches!(selector, AccessSelector::Layer(_)))
    {
        return Err(error(
            text,
            within.span(),
            "selector",
            "token",
            "within needs every select entry to be a {layer} selector",
        ));
    }
    let mode = match mode {
        None => None,
        Some(list) => {
            let list_span = list.span();
            let list = list.into_inner();
            if list.is_empty() {
                return Err(schema(
                    list_span,
                    "an access rule's source list must not be empty",
                ));
            }
            if list.len() > COLLECTION_LIMIT {
                return Err(error(
                    text,
                    list[COLLECTION_LIMIT].span(),
                    "too_large",
                    "token",
                    "access rule sources exceed 1024 entries",
                ));
            }
            let mut sources = Vec::with_capacity(list.len());
            for entry in &list {
                let name = entry.get_ref();
                if is_glob(name) {
                    sources.push(AccessSource::Glob(pattern(text, entry, true, patterns)?));
                    continue;
                }
                if !layers.contains_key(name) {
                    return Err(error(
                        text,
                        entry.span(),
                        "reference",
                        "token",
                        format!("unknown source layer {name:?}"),
                    ));
                }
                if selected.contains(&AccessSelector::Layer(name.clone())) {
                    return Err(error(
                        text,
                        entry.span(),
                        "reference",
                        "token",
                        format!("source layer {name:?} is one the rule selects"),
                    ));
                }
                sources.push(AccessSource::Layer(name.clone()));
            }
            Some(AccessMode {
                allow_only,
                sources,
                written: list.iter().map(|entry| entry.get_ref().clone()).collect(),
            })
        }
    };
    if let Some(reason) = &reason
        && reason.get_ref().trim().is_empty()
    {
        return Err(schema(
            reason.span(),
            "access rule reason must not be blank",
        ));
    }
    let paths = package_paths(&selected);
    Ok(AccessRule {
        id: id.into_inner(),
        select: selected.into_iter().collect(),
        mode,
        within: within.is_some(),
        declare_only_in,
        non_production: false,
        paths,
    })
}

/// The Rust packages a rule selects only by path, each with its paths (#1270). A package the
/// rule also selects whole is selected whole.
fn package_paths(selected: &BTreeSet<AccessSelector>) -> BTreeMap<ExternalSelector, PathSelection> {
    let mut paths: BTreeMap<&ExternalSelector, BTreeSet<Vec<String>>> = BTreeMap::new();
    for selector in selected {
        if let AccessSelector::Path(package, path) = selector
            && !selected.contains(&AccessSelector::Package(package.clone()))
        {
            paths.entry(package).or_default().insert(path.clone());
        }
    }
    paths
        .into_iter()
        .map(|(package, paths)| {
            let selection = PathSelection::new(
                package.language.clone(),
                package.package.clone(),
                package.stdlib,
                paths,
            );
            (package.clone(), selection)
        })
        .collect()
}

/// A `declare_only_in` list (#1269): member package names, nonempty and within bounds, for a
/// rule whose every selector is a Rust package that is not the standard library. Whether each
/// names a member is checked against the snapshot.
fn declared_members(
    text: &str,
    list: Spanned<Vec<Spanned<String>>>,
    selected: &BTreeSet<AccessSelector>,
) -> Result<Vec<(String, std::ops::Range<usize>)>> {
    let list_span = list.span();
    if selected.iter().any(|selector| {
        !matches!(selector, AccessSelector::Package(package)
            if package.language == "rust" && !package.stdlib)
    }) {
        return Err(error(
            text,
            list_span,
            "selector",
            "token",
            "declare_only_in needs every select entry to be a Rust package with stdlib = false",
        ));
    }
    let list = list.into_inner();
    if list.is_empty() {
        return Err(error(
            text,
            list_span,
            "schema",
            "token",
            "declare_only_in must not be empty",
        ));
    }
    if list.len() > COLLECTION_LIMIT {
        return Err(error(
            text,
            list[COLLECTION_LIMIT].span(),
            "too_large",
            "token",
            "declare_only_in exceeds 1024 entries",
        ));
    }
    Ok(list
        .into_iter()
        .map(|entry| {
            let span = entry.span();
            (entry.into_inner(), span)
        })
        .collect())
}

/// One selector: exactly one of `package`, `npm_scope` and `layer`.
fn parse_selector(
    text: &str,
    selector: &Spanned<RawAccessSelector>,
    layers: &BTreeMap<String, Layer>,
    patterns: &mut usize,
) -> Result<AccessSelector> {
    *patterns += 1;
    if *patterns > PATTERN_LIMIT {
        return Err(error(
            text,
            selector.span(),
            "too_large",
            "token",
            "aggregate selector and glob pattern limit exceeded",
        ));
    }
    let invalid = |message: &str| error(text, selector.span(), "selector", "token", message);
    let RawAccessSelector {
        language,
        package,
        npm_scope,
        stdlib,
        layer,
        path,
        resource,
        path_template,
        method,
    } = selector.get_ref();
    // #1270: a path names a module or item of a Rust package, nothing else.
    let path = match path {
        None => None,
        Some(path) => {
            let at = |span: std::ops::Range<usize>, message: &str| {
                error(text, span, "selector", "token", message)
            };
            if package.is_none() || language.as_deref() != Some("rust") {
                return Err(at(
                    path.span(),
                    "path is accepted only on a package selector with language = \"rust\"",
                ));
            }
            if path.get_ref().is_empty() {
                return Err(at(path.span(), "path must not be empty"));
            }
            let mut segments = Vec::with_capacity(path.get_ref().len());
            for segment in path.get_ref() {
                let Some(name) = item_path::segment(segment.get_ref()) else {
                    return Err(at(segment.span(), "each path segment is a Rust identifier"));
                };
                segments.push(name);
            }
            Some(segments)
        }
    };
    // #1273: `{resource = "endpoint", path_template, method?}` selects a server route.
    if let Some(resource) = resource {
        if resource != "endpoint" {
            return Err(invalid("unknown resource kind"));
        }
        if package.is_some()
            || npm_scope.is_some()
            || layer.is_some()
            || language.is_some()
            || stdlib.is_some()
        {
            return Err(invalid(
                "an endpoint selector is {resource = \"endpoint\", path_template, method?}",
            ));
        }
        let Some(path_template) = path_template.as_ref().filter(|template| {
            template.starts_with('/')
                && template.len() <= 4096
                && !template.contains(['?', '#'])
                && !template
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace())
        }) else {
            return Err(invalid(
                "an endpoint selector's path_template is a rooted path template with no query or fragment",
            ));
        };
        if let Some(method) = method
            && !ENDPOINT_METHODS.contains(&method.as_str())
        {
            return Err(invalid(
                "an endpoint selector's method is one of GET, POST, PUT, DELETE, PATCH, HEAD, OPTIONS and ANY",
            ));
        }
        return Ok(AccessSelector::Endpoint {
            method: method.clone(),
            path_template: path_template.clone(),
        });
    }
    if path_template.is_some() || method.is_some() {
        return Err(invalid(
            "path_template and method belong to a {resource = \"endpoint\"} selector",
        ));
    }
    match (package, npm_scope, layer) {
        (None, None, Some(layer)) => {
            if language.is_some() || stdlib.is_some() {
                return Err(invalid("a layer selector has no other keys"));
            }
            let Some(found) = layers.get(layer) else {
                return Err(error(
                    text,
                    selector.span(),
                    "reference",
                    "token",
                    format!("unknown layer {layer:?}"),
                ));
            };
            if found.patterns.is_empty() {
                return Err(invalid("a layer selector names a layer with paths"));
            }
            Ok(AccessSelector::Layer(layer.clone()))
        }
        (Some(package), None, None) => {
            let (Some(language), Some(stdlib)) = (language, stdlib) else {
                return Err(invalid(
                    "a package selector is exactly {language,package,stdlib}",
                ));
            };
            if !crate::references::external::valid_package(language, package, *stdlib) {
                return Err(invalid("invalid canonical external package identity"));
            }
            let package = ExternalSelector {
                language: language.clone(),
                package: package.clone(),
                stdlib: *stdlib,
            };
            Ok(match path {
                Some(path) => AccessSelector::Path(package, path),
                None => AccessSelector::Package(package),
            })
        }
        (None, Some(scope), None) => {
            let script = language
                .as_deref()
                .is_some_and(|language| matches!(language, "javascript" | "typescript"));
            if !script || *stdlib != Some(false) || !valid_scope(scope) {
                return Err(invalid(
                    "an npm_scope selector is {language,npm_scope,stdlib} with language javascript or typescript, stdlib = false and npm_scope @ and one scope name",
                ));
            }
            Ok(AccessSelector::Scope {
                language: language.clone().expect("checked language"),
                scope: scope.clone(),
            })
        }
        _ => Err(invalid(
            "an access selector has exactly one of package, npm_scope, layer and resource",
        )),
    }
}
