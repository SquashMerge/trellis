//! The Rust dependency-declaration policy (#1269): `declarations = true` on an
//! `[external_policy] deny` entry, and the `declare_only_in` access-rule mode. A workspace
//! member that declares a judged package in its `Cargo.toml` gives one instance per rule and
//! role, whose target is the member's proved crate-root module, whose destination is the
//! package and whose evidence is empty: the declarations travel as the package's
//! `ManifestEvidence`. A manifest that proves nothing is reported, never silently dropped.
use super::{Config, DECLARATIONS, ExternalSelector, error, glob_matches};
use crate::references::{
    Snapshot,
    external::{ExternalEvidence, ExternalPackage},
    work::Work,
};
use anyhow::{Context, Result, ensure};
use globset::GlobSet;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The check payload's captured Cargo manifests whose declarations could not be judged
/// (#1269): `[{sourceSetId, path}]`, in source-set and path order, empty without a
/// declaration policy. The rules diff and the ratchet read it from the CLI payload; MCP
/// leaves it out and answers the limitation.
pub(crate) const UNPROVED_MANIFESTS: &str = "unprovedManifests";

/// The check payload's nested Cargo workspace roots (#1569), for the #1269 comparisons:
/// `{proved:[{sourceSetId,path,members:[path]}],unproved:[{sourceSetId,path}]}`, each list in
/// source-set and path order, with a declaration policy and left out when both are empty.
/// `proved` names each proved nested root's manifest with its proved members' manifests;
/// `unproved` the retained nested manifests that cannot be read, do not parse, or have a
/// `workspace` key and are not a proved root. The rules diff and the ratchet read it from
/// the CLI payload, to test a declaration's own workspace root on the side that lacks it;
/// MCP leaves it out, and nothing else reads it.
pub(crate) const NESTED_WORKSPACE_ROOTS: &str = "nestedWorkspaceRoots";

/// The declarations of one package by one member's crate root, in one role.
#[derive(Debug)]
pub(crate) struct Declaration {
    /// The crate-root module's identity.
    target: Value,
    /// The declaring member's package name.
    member: String,
    selector: ExternalSelector,
    /// The package as an `externalPackage` destination.
    identity: Value,
    /// The package's descriptor, its evidence the manifest rows of these declarations.
    descriptor: Value,
    /// Declared in a dev table: the declaration has the test role.
    test: bool,
}

impl Declaration {
    /// Every field, for comparing two results (#1301).
    fn canonical(&self) -> Value {
        let Self {
            target,
            member,
            selector,
            identity,
            descriptor,
            test,
        } = self;
        json!({"target":target,"member":member,"selector":[selector.language,selector.package,selector.stdlib],
            "identity":identity,"descriptor":descriptor,"test":test})
    }
}

/// What the declaration policy reads from one snapshot.
#[derive(Debug, Default)]
pub(crate) struct Prepared {
    declarations: Vec<Declaration>,
    /// The manifests that prove nothing, as `{sourceSetId, path}`.
    unproved: Vec<Value>,
    /// The payload's [`NESTED_WORKSPACE_ROOTS`], when either list has an entry.
    nested_roots: Option<Value>,
}

impl Prepared {
    /// Every field, for comparing two results (#1301).
    pub(crate) fn canonical(&self) -> Value {
        let Self {
            declarations,
            unproved,
            nested_roots,
        } = self;
        json!({"declarations":declarations.iter().map(Declaration::canonical).collect::<Vec<_>>(),
            "unproved":unproved,"nestedRoots":nested_roots})
    }

    /// The manifests whose declarations could not be judged, for the payload.
    pub(super) fn unproved(&self) -> &[Value] {
        &self.unproved
    }

    /// The nested workspace roots, for the CLI payload (#1569).
    pub(super) fn nested_roots(&self) -> Option<&Value> {
        self.nested_roots.as_ref()
    }
}

impl Config {
    /// Whether a `deny` entry has `declarations = true` or an access rule `declare_only_in`.
    fn has_declaration_policy(&self) -> bool {
        !self.declaration_deny.is_empty()
            || self
                .access_rules
                .iter()
                .any(|rule| rule.declare_only_in.is_some())
    }

    /// Whether the declaration policy judges a declaration of `selector`.
    fn judges_declaration(&self, selector: &ExternalSelector) -> bool {
        self.declaration_deny.contains(selector)
            || self
                .access_rules
                .iter()
                .filter(|rule| rule.declare_only_in.is_some())
                .any(|rule| {
                    rule.select
                        .contains(&super::access::AccessSelector::Package(selector.clone()))
                })
    }
}

/// The declarations the policy judges, with each `declare_only_in` name checked against the
/// snapshot's proved Cargo workspace members, and the manifests that prove nothing. A member
/// gives instances only when it owns a crate root alone whose file is indexed: its library
/// root, else its binary root.
pub(super) fn prepare(
    config: &Config,
    snapshot: &Snapshot,
    scopes: &super::apps::Scopes,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Prepared> {
    if !config.has_declaration_policy() {
        return Ok(Prepared::default());
    }
    let declared =
        crate::references::external::rust_declarations(&snapshot.manifests, work, check)?;
    // #1569: the policy judges the members of this file's own scope, whose manifest no
    // nested app holds.
    let mut own = |dir: &str| -> Result<bool> {
        let manifest = if dir.is_empty() {
            "Cargo.toml".to_owned()
        } else {
            format!("{dir}/Cargo.toml")
        };
        Ok(scopes.nested(&manifest, work, check)?.is_none())
    };
    let mut members = std::collections::BTreeSet::new();
    if scopes.is_empty() {
        members = declared.members.iter().map(String::as_str).collect();
    } else {
        for (package, dir) in &declared.member_dirs {
            if own(dir)? {
                members.insert(package.as_str());
            }
        }
    }
    let mut owners = Vec::with_capacity(declared.owners.len());
    for member in declared.owners {
        if own(&member.dir)? {
            owners.push(member);
        }
    }
    for rule in &config.access_rules {
        for (name, span) in rule.declare_only_in.iter().flatten() {
            if !members.contains(name.as_str()) {
                return Err(error(
                    &config.text,
                    span.clone(),
                    "reference",
                    "token",
                    format!("unknown workspace member package {name:?}"),
                ));
            }
        }
    }
    let mut modules = BTreeMap::new();
    for doc in &snapshot.documents {
        check()?;
        if doc.key.language != "rust" {
            continue;
        }
        if let Some(module) = doc
            .declarations
            .iter()
            .find(|d| d.kind == "module" && d.ancestors.is_empty())
        {
            modules.insert(
                (doc.key.source_set_id.as_str(), doc.key.path.as_str()),
                json!({"sourceSetId":doc.key.source_set_id,"language":doc.key.language,
                    "path":doc.key.path,"sid":module.syntax_id}),
            );
        }
    }
    let mut declarations = Vec::new();
    for member in owners {
        check()?;
        let Some(target) = member
            .roots
            .iter()
            .find_map(|root| modules.get(&(member.source_set_id.as_str(), root.as_str())))
        else {
            continue;
        };
        // One instance a package and role, its declarations' evidence gathered and then
        // sorted and deduplicated once.
        let mut merged: BTreeMap<(ExternalSelector, bool), ExternalPackage> = BTreeMap::new();
        for (package, test) in member.declarations {
            ensure!(
                work.charge(1 + package.evidence.len()),
                "bounded_work: rules declaration budget"
            );
            let selector = ExternalSelector {
                language: package.identity.language.clone(),
                package: package.identity.package.clone(),
                stdlib: package.identity.standard_library,
            };
            if !config.judges_declaration(&selector) {
                continue;
            }
            match merged.entry((selector, test)) {
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    entry.get_mut().evidence.extend(package.evidence);
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(package);
                }
            }
        }
        for ((selector, test), mut package) in merged {
            sort_evidence(&mut package.evidence, work)?;
            declarations.push(Declaration {
                target: target.clone(),
                member: member.package.clone(),
                selector,
                identity: json!(package.identity),
                descriptor: json!(package),
                test,
            });
        }
    }
    let unproved = declared
        .unproved
        .into_iter()
        .map(|(source_set, path)| json!({"sourceSetId":source_set,"path":path}))
        .collect();
    let nested = &declared.nested;
    let nested_roots = (!nested.proved.is_empty() || !nested.unproved.is_empty()).then(|| {
        json!({
            "proved":nested.proved.iter().map(|(source_set, path, members)|
                json!({"sourceSetId":source_set,"path":path,"members":members})).collect::<Vec<_>>(),
            "unproved":nested.unproved.iter().map(|(source_set, path)|
                json!({"sourceSetId":source_set,"path":path})).collect::<Vec<_>>(),
        })
    });
    Ok(Prepared {
        declarations,
        unproved,
        nested_roots,
    })
}

/// Sorts and deduplicates `evidence`, charging its comparisons.
fn sort_evidence(evidence: &mut Vec<ExternalEvidence>, work: &mut Work) -> Result<()> {
    let n = evidence.len();
    ensure!(
        work.charge(n.saturating_mul(n.max(2).ilog2() as usize + 1)),
        "bounded_work: rules declaration budget"
    );
    evidence.sort();
    evidence.dedup();
    Ok(())
}

/// The one limitation of the declaration policy when a manifest proves nothing (#1269).
pub(super) fn limitation(unproved: usize) -> String {
    format!(
        "Declaration rules: {unproved} Cargo manifest{} could not be read or proved as a workspace package; {} declarations were not judged.",
        if unproved == 1 { "" } else { "s" },
        if unproved == 1 { "its" } else { "their" },
    )
}

/// Where the declaration rows of one evaluation go, and what they read.
pub(super) struct DeclarationRows<'a, 'e> {
    pub(super) config: &'a Config,
    pub(super) filter: &'e [GlobSet],
    pub(super) assignments: &'e BTreeMap<&'a str, Option<&'a str>>,
}

/// The declared packages' manifest evidence, by package identity: each item by its own JSON,
/// so that merging is one lookup an item.
pub(super) type Declared = BTreeMap<String, BTreeMap<String, Value>>;

impl DeclarationRows<'_, '_> {
    /// The `$declarations` and `declare_only_in` rows of the declarations whose crate root
    /// the filter selects, pushed to `instances` or, for a dev-table declaration,
    /// `test_only`. Returns the manifest evidence of their packages.
    pub(super) fn push(
        &self,
        prepared: &Prepared,
        instances: &mut Vec<Value>,
        test_only: &mut Vec<Value>,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Declared> {
        let Self {
            config,
            filter,
            assignments,
        } = *self;
        let mut declared = Declared::new();
        for declaration in &prepared.declarations {
            check()?;
            let path = declaration.target["path"]
                .as_str()
                .context("store_unavailable: declaration target path absent")?;
            if !glob_matches(filter, path) {
                continue;
            }
            ensure!(
                work.charge(1 + config.access_rules.len() + config.layers.len()),
                "bounded_work: rules declaration budget"
            );
            let source_layer = assignments.get(path).copied().flatten();
            let destination_layer = config
                .layers
                .iter()
                .find(|(_, layer)| layer.external.contains(&declaration.selector))
                .map(|(name, _)| name.as_str());
            let unresolved: Vec<&str> = if declaration.test {
                vec!["test_only"]
            } else {
                vec![]
            };
            let row = |rule: &str, status: &str| {
                json!({"rule":rule,"target":declaration.target,"destination":declaration.identity,
                    "sourceLayer":source_layer,"destinationLayer":destination_layer,"status":status,
                    "excepted":false,"exceptionReason":null,"constraints":[],"evidence":[],
                    "unresolved":unresolved,"referenceCount":0})
            };
            let mut rows = Vec::new();
            if config.declaration_deny.contains(&declaration.selector) {
                rows.push(row(DECLARATIONS, "deviates"));
            }
            let selector = super::access::AccessSelector::Package(declaration.selector.clone());
            for rule in &config.access_rules {
                let Some(members) = &rule.declare_only_in else {
                    continue;
                };
                if !rule.select.contains(&selector) {
                    continue;
                }
                let allowed = members.iter().any(|(name, _)| *name == declaration.member);
                rows.push(row(&rule.id, if allowed { "conforms" } else { "deviates" }));
            }
            if rows.is_empty() {
                continue;
            }
            let items = declaration.descriptor["evidence"]
                .as_array()
                .context("store_unavailable: declaration evidence absent")?;
            ensure!(
                work.charge(items.len()),
                "bounded_work: rules declaration budget"
            );
            let evidence = declared
                .entry(declaration.identity.to_string())
                .or_default();
            for item in items {
                evidence
                    .entry(item.to_string())
                    .or_insert_with(|| item.clone());
            }
            if declaration.test {
                test_only.extend(rows);
            } else {
                instances.extend(rows);
            }
        }
        Ok(declared)
    }
}

/// The references' package descriptors with the declarations' manifest evidence added after
/// their own, and the descriptors of declared packages no reference reaches; `None` when there
/// is nothing to add.
pub(super) fn with_declared(
    packages: &[Value],
    mut declared: Declared,
    prepared: &Prepared,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Option<Vec<Value>>> {
    if declared.is_empty() {
        return Ok(None);
    }
    let mut result = Vec::with_capacity(packages.len() + declared.len());
    for package in packages {
        check()?;
        let key = package["identity"].to_string();
        let Some(mut evidence) = declared.remove(&key) else {
            result.push(package.clone());
            continue;
        };
        let mut package = package.clone();
        let items = package["evidence"]
            .as_array_mut()
            .context("store_unavailable: external package evidence absent")?;
        ensure!(
            work.charge(items.len() + evidence.len()),
            "bounded_work: rules external package closure budget"
        );
        for item in items.iter() {
            evidence.remove(&item.to_string());
        }
        items.extend(evidence.into_values());
        result.push(package);
    }
    // A declared package no reference reaches: the declarations' descriptor, its evidence
    // in item order.
    for declaration in &prepared.declarations {
        check()?;
        let key = declaration.identity.to_string();
        let Some(evidence) = declared.remove(&key) else {
            continue;
        };
        let mut descriptor = declaration.descriptor.clone();
        descriptor["evidence"] = Value::Array(evidence.into_values().collect());
        result.push(descriptor);
    }
    Ok(Some(result))
}
