//! `rules_for(paths)` (#1376): what the reviewed rules say of each of a few paths, asked
//! before an edit. It reads `.trellis/rules.toml`, the paths, and the head's retained
//! `Cargo.toml` files, which say which nested workspaces are apps (#1569), through the checker's
//! own layer matching and `$layers` table, so its answer cannot drift from enforcement. A
//! path need not exist; what the head stores of one that does is passed in.
use super::{
    Config, ExceptionKind, ExternalSelector,
    access::AccessSelector,
    apps::{AppScope, LayerMatcher, nested_under, validate_implicit_layers},
    diagnostic,
    evaluate::layer_verdict,
    glob_matches,
};
use crate::references::external::ManifestInput;
use crate::references::work::{self, Work};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The most paths one `rules_for` call asks about.
pub const RULES_FOR_PATHS: usize = 20;

/// The version of the `rules_for` answer.
const VERSION: &str = "rules-for:v2";

/// What every answer says of its own limits.
const LIMITATIONS: [&str; 4] = [
    "Verdicts come from .trellis/rules.toml, each nested app's own rules file, the paths, and the head's Cargo.toml files, which say which nested Cargo workspaces are apps. App names are not checked against the checkout's apps here; trellis_rules_check reports an unknown app.",
    "References from test code are reported apart from deviations. A reference to a file or package in no layer is unknown under $layers.",
    "A role marked conditional also selects by declaration name, extends or implements, so it applies only to the declarations it selects.",
    "Access lists reference access rules only. Dependency declaration placement ($declarations and declare_only_in) depends on Cargo workspace membership, so it is left to trellis_rules_check.",
];

/// [`LIMITATIONS`] as an Explore session reads them (#1705): it lists only `trellis_explore`,
/// whose rule, layer and app targets run the checks the others leave to `trellis_rules_check`.
pub(crate) const EXPLORE_LIMITATIONS: [&str; 4] = [
    "Verdicts come from .trellis/rules.toml, each nested app's own rules file, the paths, and the head's Cargo.toml files, which say which nested Cargo workspaces are apps. App names are not checked against the checkout's apps here; a rule, layer or app target reports an unknown app.",
    LIMITATIONS[1],
    LIMITATIONS[2],
    "Access lists reference access rules only. Dependency declaration placement ($declarations and declare_only_in) depends on Cargo workspace membership, so it is left to the $declarations rule target.",
];

/// What the admitted head holds of one asked path (#1376).
pub(crate) struct PathFacts {
    pub(crate) path: String,
    /// The stored language and file-module role (`production` or `test`) of an indexed path;
    /// `None` when the head does not hold the path.
    pub(crate) stored: Option<(String, String)>,
}

/// Whether `path` is one `rules_for` path: a checkout-relative file path, not a glob, of at
/// most 4096 bytes, with no empty, `.` or `..` segment, backslash or NUL.
pub fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.contains(['\\', '\0', '*', '?'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// The policy value of a `[layer_policy]` key: `allow` only when written so.
fn policy(value: Option<&str>) -> &'static str {
    if value == Some("allow") {
        "allow"
    } else {
        "forbid"
    }
}

fn selector(selector: &AccessSelector) -> Value {
    match selector {
        AccessSelector::Layer(layer) => json!({"layer":layer}),
        AccessSelector::Package(package) => package_selector(package),
        // #1270: a module or item path inside a Rust package, as the rules file spells it
        // (raw identifiers without `r#`).
        AccessSelector::Path(package, path) => {
            let mut value = package_selector(package);
            value["path"] = json!(path);
            value
        }
        AccessSelector::Scope { language, scope } => {
            json!({"language":language,"npm_scope":scope})
        }
        // #1273: an endpoint, as the rules file spells it.
        AccessSelector::Endpoint {
            method,
            path_template,
        } => json!({"resource":"endpoint","path_template":path_template,"method":method}),
    }
}

fn package_selector(package: &ExternalSelector) -> Value {
    json!({"language":package.language,"package":package.package,"stdlib":package.stdlib})
}

/// The apps `config` names: every layer's `app` and `apps`, the authored `[apps]` and the
/// apps their `may_use` names. For a rules file that `rules check` accepts this scopes
/// layers as check's effective inventory does (an ordered layer names its app whenever two
/// or more apps exist), so the `$layers` table below is check's.
fn named_apps(config: &Config) -> Vec<crate::apps::App> {
    let mut names = BTreeSet::new();
    for layer in config.layers.values() {
        names.extend(layer.app.iter().map(|(app, _)| app.as_str()));
        names.extend(layer.apps.iter().flatten().map(|(app, _)| app.as_str()));
    }
    for app in &config.apps {
        names.insert(app.name.as_str());
        names.extend(app.may_use.iter().map(|used| used.app.as_str()));
    }
    names
        .into_iter()
        .map(|name| crate::apps::App::authored(name.to_owned(), Vec::new()))
        .collect()
}

/// The nested apps of the head's `manifests` (#1569), absorbed as `rules check` absorbs them:
/// the candidates the Cargo proof model proves, less those an authored root or a hidden layer
/// of the rules file above absorbs, decided outside in as `rules check` decides them, each
/// replaced by the apps its own rules file authors (slice 4). It reads the head's
/// `Cargo.toml` files only, with no projection, and judges no manifest but the candidates':
/// an ordinary manifest elsewhere cannot change a path's scope.
fn nested_apps(
    config: &Config,
    manifests: &[ManifestInput],
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<crate::apps::App>> {
    let candidates = super::bundle::cargo_candidates(manifests, check)?;
    if candidates.nested.is_empty() {
        return Ok(Vec::new());
    }
    nested_under(config, &candidates, check)
}

/// The file-module role of `path`: the head's stored role for an indexed path, else the
/// test-path convention, or `unknown` for a new Rust file (its parent's `#[cfg(test)]` may
/// decide) or a path Trellis does not index.
fn role<'a>(facts: &'a PathFacts, language: Option<&str>) -> &'a str {
    match (&facts.stored, language) {
        (Some((_, role)), _) => role,
        (None, None) => "unknown",
        (None, Some(_)) if crate::native_evidence::test_path(&facts.path) => "test",
        (None, Some("rust")) => "unknown",
        (None, Some(_)) => "production",
    }
}

/// The answer for `paths`, in the order asked, under `config`. Layer matching is the
/// checker's, charged to a fixed work allowance; a path that matches equally specific layers
/// carries the located error a check fails with once such a file exists. A path under a
/// nested app of the head's `manifests` (#1569) is in that app's implicit layer.
pub(crate) fn rules_for(
    config: &Config,
    paths: &[PathFacts],
    manifests: &[ManifestInput],
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Value> {
    let mut work = Work::new(work::rules_limit(paths.len(), 0));
    let patterns = config.pattern_count();
    ensure!(
        work.charge(paths.len().saturating_mul(patterns)),
        "bounded_work: layer assignment pattern budget"
    );
    // #1569: the active nested apps are real apps, so a `may_use` that names one resolves to
    // it; every other app the file names stands for itself.
    let nested = nested_apps(config, manifests, check)?;
    let mut apps: Vec<crate::apps::App> = named_apps(config)
        .into_iter()
        .filter(|named| !nested.iter().any(|app| app.name == named.name))
        .collect();
    apps.extend(nested);
    // Every layer a reference can reach, in name order (#1376): each verdict group lists its
    // layers so. The root file's, each nested file's and each implicit layer (#1569).
    let reachable: Vec<&str> = config.effective_layers(&apps);
    ensure!(
        work.charge(reachable.len()),
        "bounded_work: rules_for layer table budget"
    );
    // #1569: a root layer named like an implicit layer fails here as it fails the check.
    validate_implicit_layers(config, &apps)?;
    let scope = AppScope::new(config, &apps);
    let mut matcher = LayerMatcher::scoped(config, &apps);
    let mut answers = Vec::with_capacity(paths.len());
    for facts in paths {
        check()?;
        let path = facts.path.as_str();
        let (layer, located) = match matcher.assign(path, &mut work, check) {
            Ok(layer) => (layer, None),
            Err(error) => match diagnostic(&error) {
                Some(located) => (None, Some(located)),
                None => return Err(error),
            },
        };
        let language = match &facts.stored {
            Some((language, _)) => Some(language.as_str()),
            None => crate::capture_records::language_of_path(std::path::Path::new(path)),
        };
        let mut answer = json!({"path":path,"language":language,"indexed":facts.stored.is_some(),
            "role":role(facts, language),"layer":null,"references":[],"unassigned":null,
            "access":[],"roles":[],"exceptions":[]});
        // #1569, slice 4: the rules file that governs the path: a nested app's own, or the
        // root file; a nested app without one has its implicit layer.
        let root = scope.scope_root(path);
        let file = root.and_then(|root| config.nested_file(root));
        let governing = file.map_or(config, |file| &file.config);
        answer["scope"] = match root {
            None => Value::Null,
            Some(root) => {
                json!({"root":root,"rulesFile":file.map(|file| file.path.as_str()),
                "layerPolicy":layer_policy(governing),"denied":[]})
            }
        };
        match (layer, located) {
            (_, Some(located)) => answer["diagnostic"] = located,
            (None, None) => {
                answer["unassigned"] = json!(if governing.forbid_unassigned {
                    "forbid"
                } else {
                    "allow"
                })
            }
            (Some(name), None) => {
                answer["layer"] = match config.layer_of(name) {
                    // #1569: a nested app's one implicit layer, ordered, of that app.
                    None => {
                        let app = scope
                            .layer(name)
                            .into_iter()
                            .next()
                            .and_then(|index| scope.name(index));
                        json!({"name":name,"order":1,"app":app,"apps":null,"production":true})
                    }
                    Some(found) => {
                        let own = found.layer;
                        let report = |app: &str| scope.reported_app(found.scope(), app);
                        json!({"name":name,"order":own.order,
                            "app":own.app.as_ref().map(|(app, _)| report(app)),
                            "apps":own.apps.as_ref().map(|apps| apps.iter().map(|(app, _)| report(app)).collect::<Vec<_>>()),
                            "production":own.production})
                    }
                };
                // Every layer a reference can reach, the rules file's and each active nested
                // app's implicit one (#1569), with the verdict `rules check` gives: across
                // scopes, `cross_app` unless the source's app declares `may_use`.
                ensure!(
                    work.charge(reachable.len()),
                    "bounded_work: rules_for layer table budget"
                );
                let mut groups: BTreeMap<(&str, &str), Vec<&str>> = BTreeMap::new();
                for &other in &reachable {
                    check()?;
                    groups
                        .entry(layer_verdict(config, &scope, name, other))
                        .or_default()
                        .push(other);
                }
                answer["references"] = groups
                    .into_iter()
                    .map(|((status, key), layers)| {
                        json!({"status":status,"key":key,"layers":layers})
                    })
                    .collect();
            }
        }
        let nested = root.is_some();
        if answer.get("diagnostic").is_none() {
            answer["access"] = access(config, path, layer, nested, &mut work, check)?.into();
        }
        // #1569: this file's roles select no declaration of a nested app.
        if let Some(language) = language.filter(|_| !nested) {
            answer["roles"] = roles(config, path, language, &mut work, check)?.into();
        }
        answer["exceptions"] = exceptions(config, path, &mut work, check)?.into();
        answers.push(answer);
    }
    Ok(
        json!({"rulesForVersion":VERSION,"rulesFile":super::descriptor(config),
        "layerPolicy":layer_policy(config),
        "denied":config.external_deny.iter().map(package_selector).collect::<Vec<_>>(),
        "paths":answers,"limitations":LIMITATIONS}),
    )
}

/// One rules file's `[layer_policy]`, as `rules for` reports it.
fn layer_policy(config: &Config) -> Value {
    json!({"peers":policy(config.peers.as_deref()),
        "sharedOutbound":policy(config.shared_outbound.as_deref()),
        "unassigned":if config.forbid_unassigned { "forbid" } else { "allow" }})
}

/// The reference access rules (#1266) that apply to `path` in `layer`: as a source of references to
/// what a rule selects beyond its own layer, with whether its source lists allow it; as a
/// destination when a rule selects its own layer; and `within` when a rule forbids calls
/// between the files of its layer. `$non_production` (#1268) does not judge a source that is
/// itself in a `production = false` layer. A path in a `nested` app (#1569) is judged only by
/// the rules that protect a layer.
fn access(
    config: &Config,
    path: &str,
    layer: Option<&str>,
    nested: bool,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    let non_production = layer
        .and_then(|layer| config.layers.get(layer))
        .is_some_and(|layer| !layer.production);
    for rule in &config.access_rules {
        check()?;
        // A `declare_only_in` rule (#1269) judges Cargo declarations, which a path cannot
        // show; the limitation says so.
        if rule.declare_only_in.is_some() {
            continue;
        }
        let sources = rule.mode.as_ref().map_or(0, |mode| mode.sources.len());
        ensure!(
            work.charge(1 + rule.select.len() + sources),
            "bounded_work: rules_for access rule budget"
        );
        let own = |selected: &AccessSelector| matches!(selected, AccessSelector::Layer(name) if Some(name.as_str()) == layer);
        let selects_own = rule.select.iter().any(own);
        let others: Vec<Value> = rule
            .select
            .iter()
            .filter(|selected| {
                !own(selected) && (!nested || matches!(selected, AccessSelector::Layer(_)))
            })
            .map(selector)
            .collect();
        let row = |r#as: &str, selects: Vec<Value>, allowed: Option<bool>, mode: bool| {
            let (mode, from) = match rule.mode.as_ref().filter(|_| mode) {
                Some(found) => (
                    json!(if found.allow_only {
                        "allow_only_from"
                    } else {
                        "forbid_from"
                    }),
                    json!(found.written),
                ),
                None => (Value::Null, json!([])),
            };
            json!({"rule":rule.id,"as":r#as,"selects":selects,"mode":mode,"from":from,
                "allowed":allowed})
        };
        if let Some(mode) = &rule.mode {
            if !others.is_empty() && !(rule.non_production && non_production) {
                rows.push(row(
                    "source",
                    others,
                    Some(!mode.deviates(path, layer)),
                    true,
                ));
            }
            if selects_own {
                rows.push(row("destination", vec![json!({"layer":layer})], None, true));
            }
        }
        if rule.within && selects_own {
            rows.push(row("within", vec![json!({"layer":layer})], None, false));
        }
    }
    Ok(rows)
}

/// The roles whose `select` can choose declarations of `path` in `language`, with the
/// `[[rules]]` that apply to them (`forEach`) and those whose constraints name them
/// (`targetOf`).
fn roles(
    config: &Config,
    path: &str,
    language: &str,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    for (name, selector) in &config.roles {
        check()?;
        ensure!(
            work.charge(1 + selector.paths.len() + config.rules.len()),
            "bounded_work: rules_for role budget"
        );
        if !glob_matches(&selector.paths, path)
            || (!selector.language.is_empty() && !selector.language.iter().any(|l| l == language))
        {
            continue;
        }
        let for_each: Vec<&str> = config
            .rules
            .iter()
            .filter(|rule| &rule.role == name)
            .map(|rule| rule.id.as_str())
            .collect();
        let target_of: Vec<&str> = config
            .rules
            .iter()
            .filter(|rule| rule.constraints.iter().any(|c| &c.role == name))
            .map(|rule| rule.id.as_str())
            .collect();
        let conditional =
            selector.name.is_some() || selector.extends.is_some() || selector.implements.is_some();
        rows.push(
            json!({"role":name,"conditional":conditional,"forEach":for_each,
            "targetOf":target_of}),
        );
    }
    Ok(rows)
}

/// The `[[exceptions]]` whose target or destination is `path`.
fn exceptions(
    config: &Config,
    path: &str,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<Value>> {
    ensure!(
        work.charge(config.exception_count()),
        "bounded_work: rules_for exception budget"
    );
    let mut rows = Vec::new();
    for exception in config.all_exceptions() {
        check()?;
        let (target, destination) = match &exception.kind {
            ExceptionKind::Declaration(target) if target["path"] == path => (
                json!({"language":target["language"],"path":target["path"],"sid":target["sid"]}),
                Value::Null,
            ),
            ExceptionKind::ModulePair {
                source,
                destination,
                ..
            } if source.path == path || destination.path == path => (
                json!({"language":source.language,"path":source.path}),
                json!({"language":destination.language,"path":destination.path}),
            ),
            _ => continue,
        };
        rows.push(
            json!({"rule":exception.rule,"reason":exception.reason,"target":target,
            "destination":destination}),
        );
    }
    Ok(rows)
}
