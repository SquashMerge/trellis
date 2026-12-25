//! The architecture diff between two revisions (#1373): the production rule instances of two
//! `rules check` evaluations, compared by a portable identity. The two revisions are of one
//! checkout under its rules file, or (#1459) of two worktrees, each under its own.
//!
//! A deviation is `new` or `fixed` only when the source file's evidence on the side that lacks
//! it is at least as good as on the side that has it; otherwise the change is `unconfirmed`,
//! with the reasons. Missing evidence never makes a deviation look fixed (or new).
use super::places::{Places, pairs};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const DIFF_VERSION: &str = "rules-diff:v1";

#[cfg(test)]
thread_local! {
    /// #1269: the manifest paths the prerequisite check visits, so a test can show it stays
    /// linear in the members sharing a package.
    pub(super) static PREREQUISITE_VISITS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// The reserved rule of a production file in no layer (#1267).
const UNASSIGNED: &str = super::declarations::UNASSIGNED;

/// Evidence entries each pair keeps in the two evaluations a diff compares: the most the core
/// retains per edge, so a pair whose sites are all listed shows whether any is semantic.
pub(crate) const DIFF_EVIDENCE: usize = 50;

/// How well producer evidence covers one document at one revision, weakest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SemanticStanding {
    /// No selected producer evidence is served for the document.
    None,
    /// Evidence projected from an older semantic basis (#620).
    Projected,
    /// A selected current tuple that is partial.
    Partial,
    /// A selected current tuple that is complete.
    Complete,
}

/// A document's `(language, path)`.
pub(crate) type DocumentPath = (String, String);

/// One revision's side of a diff, for tests: its `rules check` payload (production `instances`, with
/// up to [`DIFF_EVIDENCE`] evidence entries each) and the semantic standing of every document.
#[cfg(test)]
pub(crate) struct DiffSide<'a> {
    pub(crate) check: &'a Value,
    pub(crate) standing: &'a BTreeMap<DocumentPath, SemanticStanding>,
    /// #1459: the worktree root of this side, in a diff across two worktrees; `None` when both
    /// sides are revisions of one checkout. Its explain hints name it.
    pub(crate) workspace: Option<&'a str>,
    /// #1273: this side's checkout-wide check when the read is scoped (`paths` or `app`):
    /// the source of every guard, since a resource's co-owners may lie outside the scope.
    /// `None` when `check` is already checkout-wide.
    pub(crate) guards: Option<&'a Value>,
    /// Whether Explore can show this side's instances: false for a proposed change (#1376
    /// part 2), which no index holds, and for a revision that is not its checkout's head.
    pub(crate) explain: bool,
}

/// One revision's side of a diff (#1536): its checkout-wide `rules check`, digested into the
/// [`DiffFacts`] a core keeps, and the semantic standing of every document.
pub(crate) struct FactsSide<'a> {
    pub(crate) facts: &'a DiffFacts,
    /// #1908: the places of this side's declarations, which only a diff across two worktrees
    /// reads.
    pub(crate) places: &'a [Arc<Places>],
    pub(crate) standing: &'a BTreeMap<DocumentPath, SemanticStanding>,
    /// #1459: the worktree root of this side, in a diff across two worktrees; `None` when both
    /// sides are revisions of one checkout. Its explain hints name it.
    pub(crate) workspace: Option<&'a str>,
    /// #1273: this side's checkout-wide check when the read is scoped (`paths` or `app`):
    /// the source of every guard, since a resource's co-owners may lie outside the scope.
    /// `None` when the facts are already checkout-wide.
    pub(crate) guards: Option<&'a Value>,
    /// Whether Explore can show this side's instances: false for a proposed change (#1376
    /// part 2), which no index holds, and for a revision that is not its checkout's head.
    pub(crate) explain: bool,
}

/// A rule instance's identity across revisions: the portable exception key for pairs, and
/// the declaration's SID for a declaration rule, paired across worktrees by
/// [`SideView::pair_with`]. Sorted by source path first.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    source_path: String,
    source_language: String,
    rule: String,
    destination: String,
    sid: String,
}

/// One identity's instances on one side, merged.
#[derive(Debug, PartialEq)]
struct Entry {
    status: &'static str,
    excepted: bool,
    references: u64,
    /// The first instance, which supplies identities, layers and the sample: only the fields
    /// a change prints, with only the evidence entry its sample names (#1536).
    instance: Value,
    /// Any of its listed evidence is semantic, or some of its sites are not listed.
    may_be_semantic: bool,
    /// A Cargo dependency declaration (#1269): a package destination with no references and
    /// no evidence, which follows from the manifests alone.
    definite: bool,
}

/// What one side's `rules check` says for a diff (#1373), digested from its payload: owned
/// and compact, so a core can keep it (#1536). The payload's test-only rows, unassigned
/// files and evidence beyond each instance's sample are not part of it; no diff reads them.
#[derive(Debug, PartialEq)]
pub(crate) struct DiffFacts {
    entries: BTreeMap<Key, Entry>,
    /// First-party unknown references from each source file.
    unknown: BTreeMap<DocumentPath, u64>,
    unknown_all: u64,
    unknown_first_party: u64,
    partial: BTreeSet<DocumentPath>,
    /// #1269: the paths of the Cargo manifests that proved nothing on this side. Paths, not
    /// source sets, compare, as the diff's identities do (#1459: two worktrees).
    unproved_manifests: BTreeSet<String>,
    /// #1269: the paths of the Cargo manifests each external package's descriptor cites, by
    /// the package's identity as JSON.
    package_manifests: BTreeMap<String, BTreeSet<String>>,
    /// #1569: the manifests of the proved nested workspace roots each member manifest belongs
    /// to on this side, by path: a declaration's own root. Read from the side that has the
    /// declaration, so kept only when this side has one.
    member_roots: BTreeMap<String, BTreeSet<String>>,
    /// #1569: the paths of the retained nested manifests that are no proved root on this side.
    nested_unproved: BTreeSet<String>,
    semantic: bool,
    /// What the change guards compare, from this check itself.
    guards: Guards,
    /// This side's pin, at which its hints explain.
    pin: Value,
    rules_file: Value,
}

/// One side of one diff: its facts, and what this diff adds to them.
struct SideView<'a> {
    facts: &'a DiffFacts,
    /// #1908: the entries of the base worktree, under the later side's SIDs.
    paired: Option<BTreeMap<Key, &'a Entry>>,
    /// #1273: the guards of the side's checkout-wide check, when the read is scoped.
    wide: Option<Guards>,
    /// #1269: as the lacking side, whether each package's declarations lost a prerequisite
    /// here, by the package's identity as JSON: computed once a package.
    lost_prerequisites: std::cell::RefCell<BTreeMap<String, bool>>,
    standing: &'a BTreeMap<DocumentPath, SemanticStanding>,
    workspace: Option<&'a str>,
    explain: bool,
}

impl std::ops::Deref for SideView<'_> {
    type Target = DiffFacts;
    fn deref(&self) -> &DiffFacts {
        self.facts
    }
}

/// What a side's guards compare (#1273), from its checkout-wide check: each source file's
/// unknown evidence, its partial files and each resource identity's co-owners.
#[derive(Debug, Default, PartialEq)]
struct Guards {
    /// First-party unknown references from each source file, and (#1273) the production
    /// client calls an endpoint access rule could not resolve from it.
    unknown: BTreeMap<DocumentPath, u64>,
    partial: BTreeSet<DocumentPath>,
    /// The source files of each resource identity's instances, by rule and portable
    /// destination: the co-owners a resource change's evidence is compared for.
    resources: BTreeMap<(String, String), BTreeSet<DocumentPath>>,
}

impl Guards {
    fn of(checked: &Value, check: &mut impl FnMut() -> Result<()>) -> Result<Self> {
        let mut guards = Self::default();
        for instance in checked["instances"]
            .as_array()
            .context("store_unavailable: rules diff: instances absent")?
        {
            check()?;
            let source = path_of(&instance["target"])?;
            let destination = &instance["destination"];
            if resource(destination) {
                guards
                    .resources
                    .entry((
                        text(instance, "rule")?.to_owned(),
                        portable_destination(destination)?.to_string(),
                    ))
                    .or_default()
                    .insert(source.clone());
            }
            if instance["status"] == "unknown"
                && instance["excepted"] != true
                && !external(destination)
            {
                *guards.unknown.entry(source).or_insert(0) +=
                    instance["referenceCount"].as_u64().unwrap_or(0);
            }
        }
        for entry in checked[super::UNRESOLVED_ENDPOINT_CALLS]
            .as_array()
            .into_iter()
            .flatten()
        {
            check()?;
            *guards
                .unknown
                .entry(path_of(&entry["target"])?)
                .or_insert(0) += entry["calls"].as_u64().unwrap_or(0);
        }
        guards.partial = checked["partialFiles"]
            .as_array()
            .into_iter()
            .flatten()
            .map(path_of)
            .collect::<Result<_>>()?;
        Ok(guards)
    }

    fn unknown_from(&self, source: &DocumentPath) -> u64 {
        self.unknown.get(source).copied().unwrap_or(0)
    }
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value[field]
        .as_str()
        .with_context(|| format!("store_unavailable: rules diff: {field} absent"))
}

fn path_of(identity: &Value) -> Result<DocumentPath> {
    Ok((
        text(identity, "language")?.to_owned(),
        text(identity, "path")?.to_owned(),
    ))
}

fn external(destination: &Value) -> bool {
    destination["kind"] == "externalPackage"
}

/// Whether a destination is a resource (#1273): an endpoint.
fn resource(destination: &Value) -> bool {
    destination["kind"] == "endpoint"
}

/// A destination without its source set or SID: `{language,path}` for a module, the package
/// tuple for an external package, null for an unresolved reference. An endpoint (#1273) is
/// portable as it is.
fn portable_destination(destination: &Value) -> Result<Value> {
    Ok(if destination.is_null() {
        Value::Null
    } else if resource(destination) {
        json!({"kind":"endpoint","method":text(destination, "method")?,
            "pathTemplate":text(destination, "pathTemplate")?})
    } else if external(destination) {
        json!({"kind":"externalPackage","language":destination["language"],
            "package":destination["package"],"standardLibrary":destination["standardLibrary"]})
    } else {
        let (language, path) = path_of(destination)?;
        json!({"language":language,"path":path})
    })
}

fn semantic_item(item: &Value) -> bool {
    matches!(
        item["kind"].as_str(),
        Some("semanticBinding" | "typeRelationship")
    )
}

fn status(value: &Value) -> Result<&'static str> {
    Ok(match value["status"].as_str() {
        Some("deviates") => "deviates",
        Some("unknown") => "unknown",
        Some("conforms") => "conforms",
        _ => anyhow::bail!("store_unavailable: rules diff: invalid instance status"),
    })
}

/// The worse of two statuses of one identity: deviates, then unknown, then conforms.
fn worse(a: &'static str, b: &'static str) -> &'static str {
    let rank = |status| match status {
        "deviates" => 2,
        "unknown" => 1,
        _ => 0,
    };
    if rank(b) > rank(a) { b } else { a }
}

impl DiffFacts {
    /// The pin of the check these facts digest.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn pin(&self) -> &Value {
        &self.pin
    }

    /// Digest one side's checkout-wide `rules check` payload.
    pub(crate) fn of(checked: &Value, check: &mut impl FnMut() -> Result<()>) -> Result<Self> {
        let mut entries: BTreeMap<Key, Entry> = BTreeMap::new();
        let mut unknown = BTreeMap::new();
        let (mut unknown_all, mut unknown_first_party) = (0u64, 0u64);
        let mut semantic = false;
        let instances = checked["instances"]
            .as_array()
            .context("store_unavailable: rules diff: instances absent")?;
        for instance in instances {
            check()?;
            let target = &instance["target"];
            let (language, path) = path_of(target)?;
            let rule = text(instance, "rule")?.to_owned();
            let destination = &instance["destination"];
            // A pair: a `$` rule's instance, or any with a destination, such as an access
            // rule's (#1266). A declaration rule's instance is its declaration.
            let pair = rule.starts_with('$') || !destination.is_null();
            let key = Key {
                source_path: path.clone(),
                source_language: language.clone(),
                destination: portable_destination(destination)?.to_string(),
                sid: if pair {
                    String::new()
                } else {
                    text(target, "sid")?.to_owned()
                },
                rule,
            };
            let status = status(instance)?;
            let excepted = instance["excepted"].as_bool().unwrap_or(false);
            let references = instance["referenceCount"].as_u64().unwrap_or(0);
            let evidence: Vec<&Value> = instance["evidence"]
                .as_array()
                .into_iter()
                .flatten()
                .chain(
                    instance["constraints"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|constraint| {
                            constraint["evidence"].as_array().into_iter().flatten()
                        }),
                )
                .collect();
            let listed_semantic = evidence.iter().any(|item| semantic_item(item));
            semantic |= listed_semantic;
            let listed = instance["evidence"].as_array().map_or(0, Vec::len) as u64;
            let may_be_semantic = listed_semantic || listed < references;
            let definite = external(destination) && references == 0 && listed == 0;
            if status == "unknown" && !excepted {
                unknown_all += references;
                if !external(destination) {
                    unknown_first_party += references;
                    *unknown.entry((language, path)).or_insert(0) += references;
                }
            }
            entries
                .entry(key)
                .and_modify(|entry| {
                    entry.status = worse(entry.status, status);
                    entry.excepted &= excepted;
                    entry.references += references;
                    entry.may_be_semantic |= may_be_semantic;
                    entry.definite &= definite;
                })
                .or_insert_with(|| Entry {
                    status,
                    excepted,
                    references,
                    instance: shown(instance),
                    may_be_semantic,
                    definite,
                });
        }
        let partial = checked["partialFiles"]
            .as_array()
            .into_iter()
            .flatten()
            .map(path_of)
            .collect::<Result<_>>()?;
        let manifest_of = |item: &Value| -> Result<String> { Ok(text(item, "path")?.to_owned()) };
        let unproved_manifests = checked[super::UNPROVED_MANIFESTS]
            .as_array()
            .into_iter()
            .flatten()
            .map(manifest_of)
            .collect::<Result<_>>()?;
        let nested = &checked[super::NESTED_WORKSPACE_ROOTS];
        let nested_unproved = nested["unproved"]
            .as_array()
            .into_iter()
            .flatten()
            .map(manifest_of)
            .collect::<Result<_>>()?;
        let mut package_manifests: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut member_roots: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        // Only a declaration change reads them, from the side that has the declaration.
        if entries.values().any(|entry| entry.definite) {
            for root in nested["proved"].as_array().into_iter().flatten() {
                check()?;
                let path = manifest_of(root)?;
                for member in root["members"].as_array().into_iter().flatten() {
                    let member = member
                        .as_str()
                        .context("store_unavailable: rules diff: nested root member absent")?;
                    member_roots
                        .entry(member.to_owned())
                        .or_default()
                        .insert(path.clone());
                }
            }
            for package in checked["externalPackages"].as_array().into_iter().flatten() {
                check()?;
                let manifests = package_manifests
                    .entry(package["identity"].to_string())
                    .or_default();
                for item in package["evidence"].as_array().into_iter().flatten() {
                    if item["kind"] == "manifest" {
                        manifests.insert(manifest_of(item)?);
                    }
                }
            }
        }
        Ok(Self {
            entries,
            unknown,
            unknown_all,
            unknown_first_party,
            partial,
            unproved_manifests,
            package_manifests,
            member_roots,
            nested_unproved,
            semantic,
            guards: Guards::of(checked, check)?,
            pin: pin_of(checked),
            rules_file: checked["rulesFile"].clone(),
        })
    }
}

/// The fields of an instance a change prints, and only the evidence entry its sample names.
fn shown(instance: &Value) -> Value {
    let evidence: Vec<Value> = instance["evidence"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["document"]["path"].as_str().is_some())
        .map(|item| {
            json!({"document": {"path": item["document"]["path"]},
                "lines": item.get("lines").cloned().unwrap_or(Value::Null),
                "spelling": item.get("spelling").cloned().unwrap_or(Value::Null)})
        })
        .into_iter()
        .collect();
    json!({"rule": instance["rule"], "target": instance["target"],
        "destination": instance["destination"], "sourceLayer": instance["sourceLayer"],
        "destinationLayer": instance["destinationLayer"], "evidence": evidence})
}

impl<'a> SideView<'a> {
    fn of(side: &FactsSide<'a>, check: &mut impl FnMut() -> Result<()>) -> Result<Self> {
        Ok(Self {
            facts: side.facts,
            paired: None,
            wide: side
                .guards
                .map(|wide| Guards::of(wide, check))
                .transpose()?,
            lost_prerequisites: Default::default(),
            standing: side.standing,
            workspace: side.workspace,
            explain: side.explain,
        })
    }

    /// #1908: gives this base worktree's instances `head`'s SIDs where both sides have an
    /// instance of the same rule for one declaration, as [`pairs`] pairs them.
    fn pair_with(
        &mut self,
        places: &[Arc<Places>],
        head: (&DiffFacts, &[Arc<Places>]),
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let there = pairs(places, head.1, check)?;
        let mut paired = BTreeMap::new();
        for (key, entry) in &self.facts.entries {
            check()?;
            let mut key = key.clone();
            if let Some(sid) = there.get(key.sid.as_str()) {
                let own = std::mem::replace(&mut key.sid, (*sid).to_owned());
                if !head.0.entries.contains_key(&key) {
                    key.sid = own;
                }
            }
            paired.insert(key, entry);
        }
        self.paired = Some(paired);
        Ok(())
    }

    fn entry(&self, key: &Key) -> Option<&'a Entry> {
        match &self.paired {
            Some(paired) => paired.get(key).copied(),
            None => self.facts.entries.get(key),
        }
    }

    fn keys(&self) -> Vec<&Key> {
        match &self.paired {
            Some(paired) => paired.keys().collect(),
            None => self.facts.entries.keys().collect(),
        }
    }

    /// What the change guards compare, checkout-wide (#1273).
    fn guards(&self) -> &Guards {
        self.wide.as_ref().unwrap_or(&self.facts.guards)
    }

    /// An unexcepted production deviation.
    fn deviates(&self, key: &Key) -> bool {
        self.entry(key)
            .is_some_and(|entry| entry.status == "deviates" && !entry.excepted)
    }

    fn excepted(&self, key: &Key) -> bool {
        self.entry(key).is_some_and(|entry| entry.excepted)
    }

    /// Whether a manifest a declaration of `destination` (as `has` describes it) needs
    /// proved nothing on this side (#1269). It needs the root manifest and every manifest its
    /// package's descriptor cites, which holds the declaring member's own; when the
    /// descriptor cites none, any manifest that proved nothing may be one. The cited set is
    /// borrowed, and read only when this side has a manifest that proved nothing.
    /// It also needs (#1569) the nested workspace root each cited manifest is a member of on
    /// the side `has`, its actual root and never one only above it: that root is lost when
    /// it is a retained nested manifest that is no proved root here. A package that cites no
    /// manifest takes no nested file as a root.
    /// In a diff `has` is always the other side, so the answer is kept by package.
    fn lost_prerequisite(&self, has: &SideView<'_>, destination: &Value) -> bool {
        if self.unproved_manifests.is_empty() && self.nested_unproved.is_empty() {
            return false;
        }
        let key = destination.to_string();
        if let Some(lost) = self.lost_prerequisites.borrow().get(&key) {
            return *lost;
        }
        let lost = match has
            .package_manifests
            .get(&key)
            .filter(|cited| !cited.is_empty())
        {
            Some(cited) => {
                let unproved = !self.unproved_manifests.is_empty()
                    && (self.unproved_manifests.contains("Cargo.toml") || {
                        // Each element of the smaller set is looked up in the larger one.
                        let (small, large) = if cited.len() <= self.unproved_manifests.len() {
                            (cited, &self.unproved_manifests)
                        } else {
                            (&self.unproved_manifests, cited)
                        };
                        #[cfg(test)]
                        PREREQUISITE_VISITS.with(|visits| visits.set(visits.get() + small.len()));
                        small.iter().any(|path| large.contains(path))
                    });
                unproved
                    || (!self.nested_unproved.is_empty()
                        && cited.iter().any(|member| {
                            has.member_roots.get(member).is_some_and(|roots| {
                                roots.iter().any(|root| self.nested_unproved.contains(root))
                            })
                        }))
            }
            None => !self.unproved_manifests.is_empty(),
        };
        self.lost_prerequisites.borrow_mut().insert(key, lost);
        lost
    }

    fn unknown_from(&self, source: &DocumentPath) -> u64 {
        self.unknown.get(source).copied().unwrap_or(0)
    }
}

/// Why a pair present on the side `has` and absent (or not deviating) on `lacks` is not
/// proved gone there: each condition the lacking side's evidence fails. Empty means the
/// change is confirmed.
fn reasons(key: &Key, has: &SideView<'_>, lacks: &SideView<'_>) -> Vec<&'static str> {
    // #1267 (supervisor ruling within owner item 6): a `$unassigned` instance is definite. It
    // follows only from the layer path globs and the file's stored module role, never from
    // references or semantic evidence, so weaker evidence on the other side cannot hide it:
    // it is new or fixed unconditionally.
    if key.rule == UNASSIGNED {
        return Vec::new();
    }
    let entry = has.entry(key).expect("the side has the instance");
    // #1269: a dependency declaration follows from the manifests alone, never from the source
    // file's references or semantic evidence, so weaker source evidence on the other side
    // cannot hide it: it is new or fixed when the member's manifest, and (#1569) its own
    // nested workspace root, are proved on that side too. A manifest that proved nothing
    // there leaves the declaration unknown there.
    if entry.definite {
        return if lacks.lost_prerequisite(has, &entry.instance["destination"]) {
            vec!["unknown"]
        } else {
            Vec::new()
        };
    }
    let source = (key.source_language.clone(), key.source_path.clone());
    let mut reasons = Vec::new();
    if lacks
        .entry(key)
        .is_some_and(|other| other.status == "unknown")
    {
        reasons.push("unknown");
    }
    let destination = &entry.instance["destination"];
    let destination_partial = !destination.is_null()
        && !external(destination)
        && path_of(destination).is_ok_and(|path| lacks.guards().partial.contains(&path));
    // #1273: a resource change is judged on its source and on every co-owner: each file with
    // a counted site of the identity on the side that has the instance, across the checkout
    // whatever the read's scope. A partner whose call became unresolved, or a route that
    // went away, cannot make a deviation look fixed.
    let owners: Vec<&DocumentPath> = has
        .guards()
        .resources
        .get(&(key.rule.clone(), key.destination.clone()))
        .into_iter()
        .flatten()
        .chain([&source])
        .collect();
    if owners
        .iter()
        .any(|file| lacks.guards().partial.contains(*file))
        || destination_partial
    {
        reasons.push("partialFile");
    }
    if owners
        .iter()
        .any(|file| lacks.guards().unknown_from(file) > has.guards().unknown_from(file))
    {
        reasons.push("unknownRise");
    }
    // Resource sites are syntax only, so producer evidence never weakens them.
    if !resource(destination)
        && entry.may_be_semantic
        && let Some(lacking) = lacks.standing.get(&source)
        && *lacking
            < has
                .standing
                .get(&source)
                .copied()
                .unwrap_or(SemanticStanding::None)
    {
        reasons.push("semanticEvidence");
    }
    reasons
}

/// One side's view of an identity: its status, whether excepted, and its reference count.
fn side_value(context: &SideView<'_>, key: &Key) -> Value {
    context.entry(key).map_or(Value::Null, |entry| {
        json!({"status":entry.status,"excepted":entry.excepted,"referenceCount":entry.references})
    })
}

/// The first listed site of an instance, so a reader can name the reference.
fn sample(instance: &Value) -> Value {
    instance["evidence"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|item| {
            let path = item["document"]["path"].as_str()?;
            Some(json!({"path":path,
                "lines":item.get("lines").filter(|lines| lines.is_object()).cloned().unwrap_or(Value::Null),
                "spelling":item.get("spelling").and_then(Value::as_str)}))
        })
        .unwrap_or(Value::Null)
}

/// The Explore call that shows an instance's evidence at its own revision.
fn next_call(instance: &Value, pin: &Value) -> Value {
    let mut named = json!({"target":instance["target"]});
    // #1266: any rule's instance with a destination is selected by it.
    if !instance["destination"].is_null() {
        named["destination"] = instance["destination"].clone();
    }
    json!({"tool":"trellis_explore","arguments":{"schemaVersion":1,"expectedBasis":pin,
        "target":instance["rule"],"kind":"rule","instance":named}})
}

/// One change: the identity, both sides, and the evidence pointer of the side the change
/// describes (`from`). When Explore cannot read that side (a proposal, an older revision), the
/// change points at the base's instance if Explore can read that one, and never at the head's.
fn change(
    key: &Key,
    base: &SideView<'_>,
    head: &SideView<'_>,
    from: &SideView<'_>,
    extra: Option<(&str, Vec<&'static str>)>,
) -> Result<Value> {
    let entry = from.entry(key).expect("the side has the instance");
    let instance = &entry.instance;
    let mut value = json!({
        "rule": key.rule,
        "source": {"language": key.source_language, "path": key.source_path},
        "destination": portable_destination(&instance["destination"])?,
        "sid": (!key.sid.is_empty()).then_some(&key.sid),
        "sourceLayer": instance["sourceLayer"],
        "destinationLayer": instance["destinationLayer"],
        "base": side_value(base, key),
        "head": side_value(head, key),
        "reasons": [],
        "sample": sample(instance),
    });
    if let Some((direction, reasons)) = extra {
        value["direction"] = json!(direction);
        value["reasons"] = json!(reasons);
    }
    let hint = if from.explain {
        Some((from, instance))
    } else {
        base.entry(key)
            .filter(|_| base.explain)
            .map(|entry| (base, &entry.instance))
    };
    if let Some((side, instance)) = hint {
        value["nextCall"] = next_call(instance, &side.pin);
        // #1459: across worktrees, the hint explains the row in its own side's worktree.
        if let Some(workspace) = side.workspace {
            value["nextCall"]["arguments"]["workspace"] = json!(workspace);
        }
    }
    Ok(value)
}

fn pin_of(check: &Value) -> Value {
    json!({"indexGeneration":check["indexGeneration"],"indexRevision":check["indexRevision"]})
}

/// [`diff_facts`] of two payloads, for tests.
#[cfg(test)]
pub(crate) fn diff(
    base: DiffSide<'_>,
    head: DiffSide<'_>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Value> {
    let base_facts = DiffFacts::of(base.check, &mut *check)?;
    let head_facts = DiffFacts::of(head.check, &mut *check)?;
    diff_facts(
        base.with_facts(&base_facts),
        head.with_facts(&head_facts),
        check,
    )
}

#[cfg(test)]
impl<'a> DiffSide<'a> {
    fn with_facts(self, facts: &'a DiffFacts) -> FactsSide<'a> {
        FactsSide {
            facts,
            places: &[],
            standing: self.standing,
            workspace: self.workspace,
            guards: self.guards,
            explain: self.explain,
        }
    }
}

/// The diff of two `rules check` evaluations, each digested into its [`DiffFacts`] (#1536):
/// `head`'s pin is the answer's. Across two worktrees (#1459) each side has its own rules
/// file, and the answer names the base's.
pub(crate) fn diff_facts(
    base: FactsSide<'_>,
    head: FactsSide<'_>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Value> {
    let base_pin = base.facts.pin.clone();
    let head_pin = head.facts.pin.clone();
    let rules_file = head.facts.rules_file.clone();
    let base_workspace = base
        .workspace
        .map(|root| json!({"root": root, "rulesFile": base.facts.rules_file}));
    let (base_places, head_places) = (base.places, head.places);
    let mut base = SideView::of(&base, check)?;
    let head = SideView::of(&head, check)?;
    if base_workspace.is_some() {
        base.pair_with(base_places, (head.facts, head_places), check)?;
    }
    let keys: BTreeSet<&Key> = base.keys().into_iter().chain(head.keys()).collect();
    let (mut new, mut fixed, mut unconfirmed, mut unchanged, mut exceptions) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for key in keys {
        check()?;
        match (base.deviates(key), head.deviates(key)) {
            (true, true) => unchanged.push(change(key, &base, &head, &head, None)?),
            (true, false) => {
                let why = reasons(key, &base, &head);
                if why.is_empty() {
                    fixed.push(change(key, &base, &head, &base, None)?);
                } else {
                    unconfirmed.push(change(
                        key,
                        &base,
                        &head,
                        &base,
                        Some(("disappeared", why)),
                    )?);
                }
            }
            (false, true) => {
                let why = reasons(key, &head, &base);
                if why.is_empty() {
                    new.push(change(key, &base, &head, &head, None)?);
                } else {
                    unconfirmed.push(change(key, &base, &head, &head, Some(("appeared", why)))?);
                }
            }
            (false, false) => match (base.excepted(key), head.excepted(key)) {
                (true, false) => {
                    let why = reasons(key, &base, &head);
                    exceptions.push(change(key, &base, &head, &base, Some(("unmatched", why)))?);
                }
                (false, true) => {
                    let why = reasons(key, &head, &base);
                    exceptions.push(change(key, &base, &head, &head, Some(("matched", why)))?);
                }
                _ => {}
            },
        }
    }
    let sources: BTreeSet<&DocumentPath> = base.unknown.keys().chain(head.unknown.keys()).collect();
    let mut by_source: Vec<(&DocumentPath, u64, u64)> = sources
        .into_iter()
        .map(|source| (source, base.unknown_from(source), head.unknown_from(source)))
        .filter(|(_, before, after)| before != after)
        .collect();
    by_source.sort_by(|a, b| (&a.0.1, &a.0.0).cmp(&(&b.0.1, &b.0.0)));
    let unknown_by_source: Vec<Value> = by_source
        .into_iter()
        .map(|((language, path), before, after)| {
            json!({"source":{"language":language,"path":path},"base":before,"head":after})
        })
        .collect();
    let counts = json!({"new":new.len(),"fixed":fixed.len(),"unconfirmed":unconfirmed.len(),
        "unchanged":unchanged.len(),"exceptions":exceptions.len()});
    let tier = if base.semantic || head.semantic {
        "mixed"
    } else {
        "syntax"
    };
    let mut limitations = LIMITATIONS;
    if base_workspace.is_some() {
        limitations[0] = ACROSS_WORKTREES;
    }
    let mut answer = json!({
        "rulesDiffVersion": DIFF_VERSION,
        "indexGeneration": head_pin["indexGeneration"],
        "indexRevision": head_pin["indexRevision"],
        "base": base_pin,
        "rulesFile": rules_file,
        "evidenceTier": tier,
        "counts": counts,
        "unknownReferences": {
            "base": {"all": base.unknown_all, "firstParty": base.unknown_first_party},
            "head": {"all": head.unknown_all, "firstParty": head.unknown_first_party},
        },
        "partialFiles": {"base": base.partial.len(), "head": head.partial.len()},
        "new": new,
        "unconfirmed": unconfirmed,
        "fixed": fixed,
        "exceptions": exceptions,
        "unknownBySource": unknown_by_source,
        "unchanged": unchanged,
        "limitations": limitations,
    });
    if let Some(base_workspace) = base_workspace {
        answer["baseWorkspace"] = base_workspace;
    }
    Ok(answer)
}

/// #1376 part 2: a proposal's answer names the live rules file the head was evaluated under,
/// says what the proposal side is, and reports what the patch did with each path.
pub(crate) fn proposal_answer(payload: &mut Value, rules_file: Value, proposal: Value) {
    payload["rulesFile"] = rules_file;
    if let Some(limitations) = payload["limitations"].as_array_mut() {
        limitations[0] = json!(PROPOSAL);
        limitations.push(json!(PROPOSAL_IGNORED));
    }
    payload["proposal"] = proposal;
}

/// The first limitation of a proposal's diff, in place of the one-checkout rules file's.
const PROPOSAL: &str = "The later side is the head with the patch applied in memory, under the patched .trellis/rules.toml when the patch changes it. Its changed files are measured natively; semantic evidence is the head's, kept only where neither end of a binding changed, so a deviation that rests on it is unconfirmed rather than new or fixed.";

/// What a proposal cannot know without the checkout's ignore files.
const PROPOSAL_IGNORED: &str = "A new path is evaluated as indexing would admit it, without the checkout's .gitignore and .ignore files: a path Git would ignore is still evaluated.";

/// What every diff says of itself.
const LIMITATIONS: [&str; 4] = [
    "Both revisions are evaluated under the checkout's current .trellis/rules.toml; a pin does not identify rules bytes.",
    "Pairs are compared by source and destination path: a renamed, split or merged file's deviations are fixed under the old path and new under the new one.",
    "An unconfirmed change appeared or disappeared where the other revision's evidence for its source is weaker (unknown, partial, more unknown references or less semantic evidence); it is neither new nor fixed.",
    "Only production instances are compared; test-only rows never fail a check.",
];

/// The first limitation of a diff across two worktrees (#1459), in place of the one-checkout
/// rules file's.
const ACROSS_WORKTREES: &str = "Each worktree's revision is evaluated under that worktree's own .trellis/rules.toml, read once: a rules edit between them is part of the difference. A [[rules]] instance is compared by where its declaration is written (file, kind, name and what is around it), so unchanged can mean another declaration at the same place.";
