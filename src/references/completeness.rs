//! #1688: one file-level references answer's completeness, scoped to its own sites. Each
//! recorded site is classified once, before sampling, from what proves it: a structural
//! mapping, a fresh semantic or producer binding, or nothing current. The documents whose
//! uncovered source could hold another site of the answer are probed in the store
//! ([`crate::store::unmeasured::ReferenceGaps`]).
use super::{Identity, Site, SiteResolution, SourceReferences};
use crate::native_evidence::DocumentKey;
use crate::store::unmeasured::ReferenceGaps;
use anyhow::Result;
use serde::Serialize;
use serde_json::{Value, json};

/// What proves one recorded site, kept for every site before sampling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SiteProof {
    ordinal: u32,
    /// The site has at least one target.
    mapped: bool,
    /// The site has a residual: some part of its resolution is unproven.
    residual: bool,
    /// Its structural resolution alone proves the same link, with no residual: the fallback
    /// when a semantic proof is not fresh. It fits in the record's padding.
    structural: bool,
    proof: Proof,
}

/// Whether a site's structural resolution alone proves the link its semantic resolution
/// names: some target, no residual, and exactly the semantic targets. A semantic resolution
/// that names a different target contradicts it, and one without a target proves nothing to
/// agree with.
pub(super) fn structural_proves(
    semantic: Option<&SiteResolution>,
    structural: Option<&SiteResolution>,
) -> bool {
    match (semantic, structural) {
        (Some(semantic), Some(structural)) => {
            structural.residual.is_none()
                && !structural.targets.is_empty()
                && structural.targets == semantic.targets
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Proof {
    /// Captured syntax under the structural conventions.
    Structural,
    /// A semantic binding of this stored basis: fresh exactly when the reading's freshness of
    /// the basis is `fresh` and the document is not projected (#620, #936). A later core
    /// rebases the reading (#1310), so freshness is read when the answer is selected.
    Basis(i64),
    /// A binding whose freshness the site carries itself (a producer reference, #1684, or a
    /// literal provenance): whether it is fresh.
    Fresh(bool),
}

impl SiteProof {
    pub(super) fn of(site: &Site, mapped: bool, residual: bool, structural: bool) -> Result<Self> {
        let proof = if site.mapping != "semantic" {
            Proof::Structural
        } else if let Some((basis, _)) = site.semantic_metadata.basis_fields() {
            Proof::Basis(basis)
        } else {
            Proof::Fresh(
                site.semantic_metadata
                    .get("freshness")
                    .is_some_and(|freshness| freshness.as_str() == Some("fresh")),
            )
        };
        Ok(Self {
            ordinal: u32::try_from(site.ordinal)?,
            mapped,
            residual,
            structural,
            proof,
        })
    }

    /// Whether this site's file or package link is proved now: it has a target, no residual,
    /// and a current proof. A stale, historical or pending-only claim does not prove it.
    fn proved(&self, found: &SourceReferences) -> bool {
        self.mapped && !self.residual && self.current(found)
    }

    /// Whether what resolved this site is current: a structural mapping, a fresh binding, or a
    /// structural resolution that independently proves the same destinations.
    fn current(&self, found: &SourceReferences) -> bool {
        self.structural
            || match self.proof {
                Proof::Structural => true,
                Proof::Fresh(fresh) => fresh,
                Proof::Basis(basis) => {
                    found.projection.is_none()
                        && found.reading.as_ref().is_some_and(|reading| {
                            reading
                                .freshness
                                .get(&basis)
                                .is_some_and(|freshness| freshness == "fresh")
                        })
                }
            }
    }
}

/// The first ordinal after every recorded site of `found`, whatever its targets: where a
/// display site appended to it starts (#1684).
pub(super) fn next_ordinal(found: &SourceReferences) -> usize {
    found
        .proofs
        .iter()
        .map(|proof| proof.ordinal as usize + 1)
        .max()
        .unwrap_or_default()
}

/// One answer's sites, partitioned once, and the documents its probe searches.
#[derive(Clone, Debug, Default)]
pub(crate) struct Scope {
    pub bound: u64,
    pub unproven: u64,
    /// The searched documents, in identity order: the selected sources of an outbound
    /// answer, every source of an inbound one.
    pub documents: Vec<DocumentKey>,
    /// The closed limit codes of the searched languages.
    pub limits: Vec<&'static str>,
}

/// #1856: the note and warning of a `trellis_references` answer that searched no file, naming
/// the filters its `arguments` gave.
pub(crate) fn no_file(arguments: &Value) -> String {
    let given: Vec<_> = ["paths", "prefix", "app"]
        .into_iter()
        .filter(|name| match &arguments[*name] {
            Value::Array(globs) => !globs.is_empty(),
            Value::String(text) => !text.is_empty(),
            _ => false,
        })
        .map(|name| format!("`{name}`"))
        .collect();
    let mut note = match given.as_slice() {
        [] => return "The index has no files.".into(),
        [only] => format!("No indexed file matches {only}"),
        [most @ .., last] => format!(
            "No indexed file matches {} and {last} together",
            most.join(", ")
        ),
    };
    note.push_str(if given.iter().any(|name| name == "`prefix`") {
        "; `prefix` is a directory of source files."
    } else {
        "."
    });
    note
}

/// #1856: the same, for the `relation` of an Explore section whose `paths` leave it no file.
pub(crate) fn no_relation_file(relation: &str) -> String {
    format!("No indexed file to search for {relation} matches `paths`.")
}

/// #1863: the same, for an Explore section that reads the target's own files.
pub(crate) fn no_target_file(aspect: &str) -> String {
    format!("`{aspect}` is empty: `paths` leave out every file of the target.")
}

/// Every limit code, closed.
pub(crate) const LIMIT_CODES: [&str; 5] = [
    "structuralConventions",
    "rustNames",
    "javascriptNames",
    "pythonNames",
    "javaNames",
];

/// The limit codes, in the order of the answer's `limitations`, with the languages each
/// covers (#1672's compact codes).
const LIMITS: [(&str, &[&str]); 4] = [
    ("rustNames", &["rust"]),
    ("javascriptNames", &["javascript", "typescript"]),
    ("pythonNames", &["python"]),
    ("javaNames", &["java"]),
];

impl Scope {
    /// Add one searched document, whether or not it has site rows.
    pub(super) fn document(&mut self, identity: &Identity) {
        self.documents.push(DocumentKey {
            source_set_id: identity.source_set_id.clone(),
            language: identity.language.clone(),
            path: identity.path.clone(),
        });
        let code = LIMITS
            .iter()
            .find(|(_, languages)| languages.contains(&identity.language.as_str()))
            .map(|(code, _)| *code);
        if let Some(code) = code
            && !self.limits.contains(&code)
        {
            self.limits.push(code);
        }
    }

    /// Partition one searched source's recorded sites. A site is in the relation when
    /// `relevant` keeps it by ordinal (an outbound answer keeps every mapped site), when it has
    /// a residual, which could reach any destination, or when its targets are not proved: a
    /// stale claim of a target outside an inbound answer's destinations cannot rule it out. A
    /// site with no target and no residual resolved to nothing outside its own file and is not
    /// in the relation, but only when that result is current; otherwise it is unproven.
    pub(super) fn add(
        &mut self,
        found: &SourceReferences,
        relevant: impl Fn(u32) -> bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        for proof in &found.proofs {
            check()?;
            let current = proof.current(found);
            let proved = proof.proved(found);
            // A site with no target and no residual is in no relation only when that result is
            // current: a binding that is not fresh (a possibly stale external exclusion over an
            // unresolved structural site, say) proves no such absence.
            if !(proof.residual
                || (proof.mapped && (!proved || relevant(proof.ordinal)))
                || (!proof.mapped && !current))
            {
                continue;
            }
            if proved {
                self.bound += 1;
            } else {
                self.unproven += 1;
            }
        }
        Ok(())
    }

    pub(crate) fn limit_codes(&self) -> Vec<&'static str> {
        std::iter::once("structuralConventions")
            .chain(
                LIMITS
                    .iter()
                    .map(|(code, _)| *code)
                    .filter(|code| self.limits.contains(code)),
            )
            .collect()
    }

    /// The closed `completeness` object: a few hundred bytes, whatever the answer's size.
    pub(crate) fn value(&self, gaps: &ReferenceGaps) -> Value {
        let complete = self.unproven == 0 && gaps.documents == 0;
        let plural =
            |n: u64, one: &'static str, many: &'static str| if n == 1 { one } else { many };
        let mut clauses = Vec::new();
        if complete {
            clauses.push(format!(
                "All {} reference {} in scope are proved, and no uncovered source in the {} searched {} could hold another",
                self.bound,
                plural(self.bound, "site", "sites"),
                self.documents.len(),
                plural(self.documents.len() as u64, "document", "documents"),
            ));
        } else {
            if self.unproven > 0 {
                clauses.push(format!(
                    "{} unproven reference {}",
                    self.unproven,
                    plural(self.unproven, "site", "sites")
                ));
            }
            if gaps.documents > 0 {
                let causes: Vec<String> = gaps
                    .causes()
                    .iter()
                    .map(|(cause, documents)| format!("{cause} {documents}"))
                    .collect();
                clauses.push(format!(
                    "uncovered source in {} {} could hold a site ({}; see gaps)",
                    gaps.documents,
                    plural(gaps.documents, "document", "documents"),
                    causes.join(", ")
                ));
            }
        }
        let mut note = clauses.join("; ");
        if let Some(first) = note.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        json!({
            "status": if complete { "complete" } else { "partial" },
            "truncated": false,
            "boundSites": self.bound,
            "unprovenSites": self.unproven,
            "gapDocuments": gaps.documents,
            "gaps": gaps.samples.iter()
                .map(|gap| json!({"path":gap.path,"line":gap.line,"cause":gap.cause}))
                .collect::<Vec<_>>(),
            "gapCauses": gaps.causes().iter()
                .map(|(cause, documents)| json!({"cause":cause,"count":documents}))
                .collect::<Vec<_>>(),
            "limits": self.limit_codes(),
            // #1790: `limits` names the structural conventions; the note no longer repeats it.
            "note": format!("{note}."),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{Proof, SiteProof};

    /// `source.js` with one site of each kind given to [`record_site`], into `a.js`.
    fn base_with(sites: &[(Option<&str>, Option<&'static str>)]) -> (ReferenceBase, usize) {
        let snapshot = parallel_tests::snapshot_of(&[
            (
                "source.js",
                "import { a } from './a.js'; export function run() { a(); }\n",
            ),
            ("a.js", "export function a() {}\n"),
            ("b.js", "export function b() {}\n"),
        ]);
        let mut base = resolve_all(&snapshot, &mut || Ok(())).unwrap();
        let source = base
            .identities
            .iter()
            .position(|identity| identity.path == "source.js")
            .unwrap();
        let a = base
            .identities
            .iter()
            .position(|identity| identity.path == "a.js")
            .unwrap();
        let mut found = (*base.sources[source].take().unwrap()).clone();
        let template = found
            .edges
            .values()
            .flat_map(|edge| edge.calls.iter().chain(&edge.others))
            .next()
            .unwrap()
            .clone();
        found.edges.clear();
        found.coverage.clear();
        found.unresolved.clear();
        found.unresolved_owners.clear();
        found.proofs.clear();
        found.mapped = 0;
        found.semantic = 0;
        let mut work = Work::new(10_000);
        for (ordinal, (freshness, residual)) in sites.iter().enumerate() {
            let mut site = template.clone();
            site.ordinal = ordinal;
            if let Some(freshness) = freshness {
                site.mapping = "semantic";
                site.semantic_metadata = SemanticMetadata::default();
                let freshness = freshness.split(',').next().unwrap();
                site.semantic_metadata
                    .insert("freshness".into(), json!(freshness));
            }
            let targets = match residual {
                Some("unmapped" | "excluded") => BTreeSet::new(),
                Some("external") => {
                    BTreeSet::from([Target::External(external::ExternalIdentity {
                        kind: external::ExternalKind::ExternalPackage,
                        source_set_id: "s".into(),
                        language: "javascript".into(),
                        package: "left-pad".into(),
                        standard_library: false,
                    })])
                }
                _ => BTreeSet::from([Target::Native(a)]),
            };
            record_site(
                &mut found,
                site,
                SiteResolution {
                    targets,
                    residual: residual
                        .filter(|kind| !matches!(*kind, "external" | "excluded"))
                        .map(|_| "retained residual"),
                    ..SiteResolution::default()
                },
                *freshness == Some("stale, structural"),
                1,
                &mut work,
                &mut || Ok(()),
            )
            .unwrap();
        }
        found.shrink_to_fit();
        base.sample_limit = 1;
        base.sources[source] = Some(Arc::new(found));
        (base, source)
    }

    fn files(paths: &[&str]) -> BTreeSet<String> {
        paths.iter().map(|path| (*path).to_owned()).collect()
    }

    /// Sites are partitioned before sampling: a structural mapping is bound; a mapped site
    /// with a residual counts once, as unproven; a stale-only binding is unproven although
    /// the edge samples one site.
    #[test]
    fn partitions_unsampled_sites_once_by_proof() {
        let (base, _) = base_with(&[
            (None, None),
            (None, None),
            (Some("possiblyStale"), None),
            (Some("possiblyStale"), None),
            (Some("fresh"), None),
            (None, Some("mapped")),
        ]);
        let sources = files(&["source.js"]);
        let out = base
            .select_files(&sources, &[], 1, SiteRules::default(), &mut || Ok(()))
            .unwrap();
        assert_eq!((out.scope.bound, out.scope.unproven), (3, 3));
        assert_eq!(out.data["counts"]["mappedSites"], 6);
        assert_eq!(out.data["counts"]["unresolvedSites"], 1);
        let edge = &out.data["production"][0];
        assert_eq!(edge["sites"].as_array().unwrap().len(), 1);
        assert_eq!(out.scope.documents.len(), 1);
        assert_eq!(
            out.scope.limit_codes(),
            ["structuralConventions", "javascriptNames"]
        );
        let incoming = base
            .select_incoming(&sources, &files(&["a.js"]), &[], 1, &mut || Ok(()))
            .unwrap();
        assert_eq!((incoming.scope.bound, incoming.scope.unproven), (3, 3));
    }

    /// An inbound answer counts the measured unresolved sites of its sources, which could
    /// reach any destination, without listing them; an empty destination set has no relation.
    #[test]
    fn inbound_counts_unresolved_candidates_without_rows() {
        let (base, _) = base_with(&[(None, None), (None, Some("unmapped"))]);
        let sources = files(&["source.js"]);
        let into_b = base
            .select_incoming(&sources, &files(&["b.js"]), &[], 1, &mut || Ok(()))
            .unwrap();
        assert_eq!((into_b.scope.bound, into_b.scope.unproven), (0, 1));
        assert!(into_b.data["unresolved"].as_array().unwrap().is_empty());
        assert!(into_b.data["production"].as_array().unwrap().is_empty());
        assert_eq!(into_b.scope.documents.len(), 1);
        let into_a = base
            .select_incoming(&sources, &files(&["a.js"]), &[], 1, &mut || Ok(()))
            .unwrap();
        assert_eq!((into_a.scope.bound, into_a.scope.unproven), (1, 1));
        let nothing = base
            .select_incoming(&sources, &BTreeSet::new(), &[], 1, &mut || Ok(()))
            .unwrap();
        assert_eq!((nothing.scope.bound, nothing.scope.unproven), (0, 0));
        assert!(nothing.scope.documents.is_empty());
    }

    /// Checkout-wide catch-up keeps the legacy `partial` diagnostic, but an answer whose own
    /// sites are proved stays complete.
    #[test]
    fn unrelated_catch_up_leaves_a_proved_answer_complete() {
        let (mut base, _) = base_with(&[(None, None)]);
        base.document_status = [0, 1, 0];
        let out = base
            .select_files(
                &files(&["source.js"]),
                &[],
                1,
                SiteRules::default(),
                &mut || Ok(()),
            )
            .unwrap();
        assert_eq!(out.data["partial"], true);
        let value = out.scope.value(&Default::default());
        assert_eq!(value["status"], "complete", "{value}");
        assert_eq!(value["boundSites"], 1);
    }

    /// A stored basis proves a site only while the reading finds it fresh and the document is
    /// not projected from an older basis.
    #[test]
    fn a_basis_binding_proves_only_while_fresh_and_current() {
        let (base, source) = base_with(&[(None, None)]);
        let mut found = (**base.sources[source].as_ref().unwrap()).clone();
        let proof = SiteProof {
            ordinal: 0,
            mapped: true,
            residual: false,
            structural: false,
            proof: Proof::Basis(7),
        };
        assert!(!proof.proved(&found), "no reading proves nothing");
        found.reading = Some(crate::architecture_inputs::SemanticReading {
            native: "native".into(),
            freshness: BTreeMap::from([(7, "fresh".into())]),
        });
        assert!(proof.proved(&found));
        found
            .reading
            .as_mut()
            .unwrap()
            .freshness
            .insert(7, "stale".into());
        assert!(!proof.proved(&found));
    }

    /// A stale semantic proof falls back to a structural resolution that alone proves the
    /// same link; without one, or against one that names another target, it stays unproven.
    #[test]
    fn a_stale_binding_falls_back_only_to_an_agreeing_structural_proof() {
        let (base, _) = base_with(&[(Some("stale, structural"), None), (Some("stale"), None)]);
        let out = base
            .select_files(
                &files(&["source.js"]),
                &[],
                1,
                SiteRules::default(),
                &mut || Ok(()),
            )
            .unwrap();
        assert_eq!((out.scope.bound, out.scope.unproven), (1, 1));
        let to = |targets: &[usize]| SiteResolution {
            targets: targets.iter().map(|&t| Target::Native(t)).collect(),
            ..SiteResolution::default()
        };
        assert!(super::structural_proves(Some(&to(&[1])), Some(&to(&[1]))));
        assert!(
            !super::structural_proves(Some(&to(&[1])), Some(&to(&[2]))),
            "a semantic target that contradicts the structural one is not proved by it"
        );
        assert!(!super::structural_proves(Some(&to(&[1])), None));
        assert!(!super::structural_proves(None, Some(&to(&[1]))));
        let residual = SiteResolution {
            residual: Some("cut"),
            ..to(&[1])
        };
        assert!(!super::structural_proves(Some(&to(&[1])), Some(&residual)));
        assert!(!super::structural_proves(Some(&to(&[])), Some(&to(&[]))));
    }

    /// Display sites are numbered after every recorded site, so trailing sites without a
    /// native target never share an ordinal with one, and an inbound answer never credits an
    /// external site as a member's.
    #[test]
    fn display_ordinals_follow_every_recorded_site() {
        let (base, source) = base_with(&[
            (None, None),
            (None, Some("external")),
            (None, Some("external")),
        ]);
        let found = base.sources[source].as_ref().unwrap();
        let native_only = found
            .edges
            .values()
            .filter_map(|edge| edge.membership.last().map(|&(o, _)| o as usize + 1))
            .max()
            .unwrap();
        assert_eq!(
            native_only, 1,
            "the native membership ends before the external sites"
        );
        assert_eq!(super::next_ordinal(found), 3);
        // An inbound answer counts the native site, never the external ones.
        let incoming = base
            .select_incoming(
                &files(&["source.js"]),
                &files(&["a.js"]),
                &[],
                1,
                &mut || Ok(()),
            )
            .unwrap();
        assert_eq!((incoming.scope.bound, incoming.scope.unproven), (1, 0));
    }

    /// A stale claim of a target outside an inbound answer's destinations cannot rule the
    /// site out: it counts as unproven unless an agreeing structural resolution proves it.
    #[test]
    fn a_stale_target_outside_the_destinations_stays_a_candidate() {
        let (base, _) = base_with(&[(Some("stale"), None), (Some("stale, structural"), None)]);
        let into_b = base
            .select_incoming(
                &files(&["source.js"]),
                &files(&["b.js"]),
                &[],
                1,
                &mut || Ok(()),
            )
            .unwrap();
        assert_eq!((into_b.scope.bound, into_b.scope.unproven), (0, 1));
    }

    /// A semantic external exclusion over an unresolved structural site leaves no target and
    /// no residual. Only a fresh one proves the site is in no relation; a possibly stale one
    /// is unproven.
    #[test]
    fn a_possibly_stale_exclusion_stays_unproven() {
        for (freshness, unproven) in [("possiblyStale", 1), ("fresh", 0)] {
            let (base, _) = base_with(&[(Some(freshness), Some("excluded"))]);
            let out = base
                .select_files(
                    &files(&["source.js"]),
                    &[],
                    1,
                    SiteRules::default(),
                    &mut || Ok(()),
                )
                .unwrap();
            assert_eq!(out.data["counts"]["unresolvedSites"], 0, "{freshness}");
            assert!(out.data["production"].as_array().unwrap().is_empty());
            assert_eq!(
                (out.scope.bound, out.scope.unproven),
                (0, unproven),
                "{freshness}"
            );
            assert_eq!(
                out.scope.value(&Default::default())["status"],
                if unproven == 0 { "complete" } else { "partial" }
            );
            let incoming = base
                .select_incoming(
                    &files(&["source.js"]),
                    &files(&["a.js"]),
                    &[],
                    1,
                    &mut || Ok(()),
                )
                .unwrap();
            assert_eq!(incoming.scope.unproven, unproven, "{freshness}");
        }
    }

    #[test]
    fn gap_causes_count_and_order_by_documents() {
        let mut gaps = crate::store::unmeasured::ReferenceGaps {
            documents: 3,
            ..Default::default()
        };
        gaps.causes.insert("syntaxError", 1);
        gaps.causes.insert("opaqueMacros", 2);
        let scope = super::Scope {
            bound: 4,
            ..Default::default()
        };
        let value = scope.value(&gaps);
        assert_eq!(value["status"], "partial");
        assert_eq!(
            value["gapCauses"],
            json!([{"cause":"opaqueMacros","count":2},{"cause":"syntaxError","count":1}])
        );
        assert!(
            value["note"]
                .as_str()
                .unwrap()
                .contains("opaqueMacros 2, syntaxError 1"),
            "{value}"
        );
    }
}
