//! The Rust dependency-declaration policy (#1269): `declarations = true` on an
//! `[external_policy] deny` entry, and the `declare_only_in` access-rule mode. A Cargo
//! dependency declaration of a workspace member is an instance whose target is the member's
//! proved crate-root module, whose destination is the declared package and whose evidence is
//! empty: the declaration itself travels as the package's `ManifestEvidence`.
use super::{Config, DECLARATIONS, ExternalSelector, error, glob_matches};
use crate::references::{Snapshot, external::ExternalPackage, work::Work};
use anyhow::{Context, Result, ensure};
use globset::GlobSet;
use serde_json::{Value, json};
use std::collections::BTreeMap;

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
    pub(crate) fn canonical(&self) -> Value {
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
/// snapshot's proved Cargo workspace members. A member gives instances only when it owns a
/// crate root alone whose file is indexed: its library root, else its binary root.
pub(super) fn prepare(
    config: &Config,
    snapshot: &Snapshot,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<Declaration>> {
    if !config.has_declaration_policy() {
        return Ok(Vec::new());
    }
    let declared =
        crate::references::external::rust_declarations(&snapshot.manifests, work, check)?;
    for rule in &config.access_rules {
        for (name, span) in rule.declare_only_in.iter().flatten() {
            if !declared.members.contains(name) {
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
    let mut result = Vec::new();
    for member in declared.owners {
        check()?;
        let Some(target) = member
            .roots
            .iter()
            .find_map(|root| modules.get(&(member.source_set_id.as_str(), root.as_str())))
        else {
            continue;
        };
        // One instance a package and role, its declarations' evidence merged.
        let mut merged: BTreeMap<(ExternalSelector, bool), ExternalPackage> = BTreeMap::new();
        for (package, test) in member.declarations {
            ensure!(work.charge(1), "bounded_work: rules declaration budget");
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
                    let evidence = &mut entry.get_mut().evidence;
                    evidence.extend(package.evidence);
                    evidence.sort();
                    evidence.dedup();
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(package);
                }
            }
        }
        for ((selector, test), package) in merged {
            result.push(Declaration {
                target: target.clone(),
                member: member.package.clone(),
                selector,
                identity: json!(package.identity),
                descriptor: json!(package),
                test,
            });
        }
    }
    Ok(result)
}

/// Where the declaration rows of one evaluation go, and what they read.
pub(super) struct DeclarationRows<'a, 'e> {
    pub(super) config: &'a Config,
    pub(super) filter: &'e [GlobSet],
    pub(super) assignments: &'e BTreeMap<&'a str, Option<&'a str>>,
}

impl DeclarationRows<'_, '_> {
    /// The `$declarations` and `declare_only_in` rows of the declarations whose crate root
    /// the filter selects, pushed to `instances` or, for a dev-table declaration,
    /// `test_only`. Returns the descriptors of their packages, by identity.
    pub(super) fn push(
        &self,
        declarations: &[Declaration],
        instances: &mut Vec<Value>,
        test_only: &mut Vec<Value>,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<BTreeMap<String, Value>> {
        let Self {
            config,
            filter,
            assignments,
        } = *self;
        let mut descriptors: BTreeMap<String, Value> = BTreeMap::new();
        for declaration in declarations {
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
            merge_descriptor(&mut descriptors, &declaration.descriptor);
            if declaration.test {
                test_only.extend(rows);
            } else {
                instances.extend(rows);
            }
        }
        Ok(descriptors)
    }
}

/// Adds `descriptor`'s evidence to the descriptor of its identity in `descriptors`.
fn merge_descriptor(descriptors: &mut BTreeMap<String, Value>, descriptor: &Value) {
    let key = descriptor["identity"].to_string();
    match descriptors.get_mut(&key) {
        Some(existing) => add_evidence(existing, descriptor),
        None => {
            descriptors.insert(key, descriptor.clone());
        }
    }
}

/// Adds each evidence item of `from` that `into` does not have to `into`.
fn add_evidence(into: &mut Value, from: &Value) {
    let Some(items) = into["evidence"].as_array_mut() else {
        return;
    };
    for item in from["evidence"].as_array().into_iter().flatten() {
        if !items.contains(item) {
            items.push(item.clone());
        }
    }
}

/// The references' package descriptors with the declarations' manifest evidence added, and
/// the descriptors of declared packages no reference reaches.
pub(super) fn with_declared(
    packages: &[Value],
    mut declared: BTreeMap<String, Value>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<Value>> {
    if declared.is_empty() {
        return Ok(packages.to_vec());
    }
    let mut result = Vec::with_capacity(packages.len() + declared.len());
    for package in packages {
        check()?;
        ensure!(
            work.charge(1),
            "bounded_work: rules external package closure budget"
        );
        let key = package["identity"].to_string();
        let mut package = package.clone();
        if let Some(descriptor) = declared.remove(&key) {
            add_evidence(&mut package, &descriptor);
        }
        result.push(package);
    }
    result.extend(declared.into_values());
    Ok(result)
}
