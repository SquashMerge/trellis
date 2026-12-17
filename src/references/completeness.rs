//! #1688: one file-level references answer's completeness, scoped to its own sites. Each
//! recorded site is classified once, before sampling, from what proves it: a structural
//! mapping, a fresh semantic or producer binding, or nothing current. The documents whose
//! uncovered source could hold another site of the answer are probed in the store
//! ([`crate::store::unmeasured::ReferenceGaps`]).
use super::{Identity, Site, SourceReferences};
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
    proof: Proof,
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
    pub(super) fn of(site: &Site, mapped: bool, residual: bool) -> Result<Self> {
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
            proof,
        })
    }

    /// Whether this site's file or package link is proved now: it has a target, no residual,
    /// and a structural mapping or a fresh binding. A stale, historical or pending-only claim
    /// does not prove it.
    fn proved(&self, found: &SourceReferences) -> bool {
        self.mapped
            && !self.residual
            && match self.proof {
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
    /// Add one searched source: its document, and each recorded site `relevant` keeps by
    /// ordinal, or that has a residual, which could reach any destination. A site with no
    /// target and no residual resolved to nothing outside its own file and is not in the
    /// relation.
    pub(super) fn add(
        &mut self,
        identity: &Identity,
        found: &SourceReferences,
        relevant: impl Fn(u32) -> bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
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
        for proof in &found.proofs {
            check()?;
            if !(proof.residual || (proof.mapped && relevant(proof.ordinal))) {
                continue;
            }
            if proof.proved(found) {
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
            "note": format!("{note}. Structural conventions are not compiler resolution; see limitations."),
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
                site.semantic_metadata
                    .insert("freshness".into(), json!(freshness));
            }
            let targets = if *residual == Some("unmapped") {
                BTreeSet::new()
            } else {
                BTreeSet::from([Target::Native(a)])
            };
            record_site(
                &mut found,
                site,
                SiteResolution {
                    targets,
                    residual: residual.map(|_| "retained residual"),
                    ..SiteResolution::default()
                },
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
