//! The canonical form of a [`ReferenceBase`] (#1301): every field, so two results compare
//! equal only when every read of them answers the same.
use super::{
    EdgeSites, MAX_SAMPLE_LIMIT, ReferenceBase, Site, SiteCoverage, SourceReferences, Target,
};
use anyhow::Result;
use serde_json::{Value, json};

impl ReferenceBase {
    /// Every field, plus the selected JSON of every source at the largest sample limit.
    pub(crate) fn canonical(&self) -> Result<Value> {
        // Exhaustive, so a new field fails to compile until it is compared.
        let Self {
            pin,
            partial_files,
            identities,
            modules,
            sources,
            external_packages,
            rust_catalog_digest: _,
            python_catalog_digest: _,
            javascript_catalog_digest: _,
            java_catalog_digest: _,
            source_facts: _,
            rust_crates,
            producers,
            document_status,
            sample_limit,
            work_used,
        } = self;
        let selected = self.select_where(
            &[],
            None,
            None,
            &[],
            MAX_SAMPLE_LIMIT.min(*sample_limit),
            &mut || Ok(()),
        )?;
        let coverage: Vec<Value> = selected
            .coverage
            .iter()
            .map(|((path, test), row)| json!([path, test, coverage_row(row)]))
            .collect();
        Ok(json!({
            "pin": pin,
            "partialFiles": partial_files,
            "identities": identities,
            "modules": modules,
            "sources": sources
                .iter()
                .enumerate()
                .map(|(index, source)| source.as_deref().map(|source| source.canonical(&external_packages.by_source[index])))
                .collect::<Vec<_>>(),
            "externalPackages": external_packages.canonical(),
            "rustCatalogDigest": hex::encode(self.rust_catalog_digest()),
            "pythonCatalogDigest": hex::encode(self.python_catalog_digest()),
            "javascriptCatalogDigest": hex::encode(self.javascript_catalog_digest()),
            "javaCatalogDigest": hex::encode(self.java_catalog_digest()),
            "sourceFacts": self.source_facts().iter().map(super::SourceFacts::canonical).collect::<Vec<_>>(),
            "rustCrates": rust_crates.canonical(),
            "producers": producers,
            "documentStatus": document_status,
            "sampleLimit": sample_limit,
            "workUsed": work_used,
            "selected": {
                "data": selected.data,
                "modules": selected.modules,
                "coverage": coverage,
            },
        }))
    }
}

impl SourceReferences {
    fn canonical(&self, descriptors: &super::SourcePackageDescriptors) -> Value {
        let Self {
            projection,
            reading,
            edges,
            unresolved,
            unresolved_owners,
            proof,
            packages,
            coverage,
            mapped,
            semantic,
            reexports,
            globs,
            proofs,
        } = self;
        let edges: Vec<Value> = edges
            .iter()
            .map(|((target, test, gates), sites)| {
                let EdgeSites {
                    count,
                    semantic,
                    membership,
                    kinds,
                    owners,
                    calls,
                    others,
                    call_facts,
                    witnesses,
                    witness_counts: _,
                    paths,
                    path_counts: _,
                } = sites;
                json!({
                    "target": match target {
                        Target::Native(index) => json!({"native": index}),
                        Target::External(identity) => json!({"external": identity}),
                    },
                    "test": test,
                    "gates": gates,
                    "count": count,
                    "semantic": semantic,
                    "membership": membership,
                    "kinds": kinds,
                    "owners": owners.canonical(),
                    "calls": calls.iter().map(Site::canonical).collect::<Vec<_>>(),
                    "others": others.iter().map(Site::canonical).collect::<Vec<_>>(),
                    "witnesses": witnesses.iter().map(Site::canonical).collect::<Vec<_>>(),
                    "callFacts": call_facts.iter().map(|fact| {
                        json!([fact.owner, fact.target.as_ref().map(|(key, sid)| json!([key, sid.as_ref()])),
                            fact.anonymous, fact.ordinal, fact.attribution])
                    }).collect::<Vec<_>>(),
                    "paths": paths.iter().map(|(path, tally)| {
                        json!([path.segments, path.star, tally.count, tally.kinds, tally.owners.canonical()])
                    }).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!({
            "projection": projection,
            "reading": reading,
            "edges": edges,
            "unresolved": unresolved
                .iter()
                .map(|(site, reason)| json!([site.canonical(), reason]))
                .collect::<Vec<_>>(),
            "unresolvedOwners": unresolved_owners
                .iter()
                .map(|((test, gates), owners)| json!([test, gates, owners.canonical()]))
                .collect::<Vec<_>>(),
            "proof": proof,
            "membership": packages,
            "packages": descriptors.iter().collect::<Vec<_>>(),
            "coverage": coverage
                .iter()
                .map(|((test, gates), row)| json!([test, gates, coverage_row(row)]))
                .collect::<Vec<_>>(),
            "mapped": mapped,
            "semantic": semantic,
            "proofs": proofs,
            "reexports": reexports
                .iter()
                .map(|(suffix, reexport)| {
                    // Exhaustive, so a new field fails to compile until it is compared.
                    let super::Reexport {
                        declarations,
                        aliases,
                        bounded,
                    } = reexport;
                    json!([suffix, declarations, aliases, bounded])
                })
                .collect::<Vec<_>>(),
            "globs": globs
                .iter()
                .map(|(suffix, module)| {
                    let sources: Vec<Value> = module
                        .sources
                        .iter()
                        .map(|source| match source {
                            super::GlobSource::Module(document, key) => json!([document, key]),
                            super::GlobSource::Bounded => json!("bounded"),
                        })
                        .collect();
                    json!([suffix, module.named, sources])
                })
                .collect::<Vec<_>>(),
        })
    }
}

fn coverage_row(row: &SiteCoverage) -> Value {
    // Exhaustive, so a new field fails to compile until it is compared.
    let SiteCoverage {
        sites,
        mapped,
        unresolved,
        semantic,
    } = row;
    json!([sites, mapped, unresolved, semantic])
}

impl Site {
    /// The serialized site and the fields its JSON skips.
    fn canonical(&self) -> Value {
        // Exhaustive, so a new field fails to compile until it is compared. Add the
        // fields skipped by the public JSON, and the metadata's stored basis, here.
        let Self {
            owner_syntax_id: _,
            role: _,
            range: _,
            lines: _,
            relation_kind: _,
            spelling: _,
            call_id: _,
            caller: _,
            caller_reason: _,
            owner: _,
            target: _,
            target_reason: _,
            mapping: _,
            provenance_id: _,
            semantic_metadata,
            gates,
            ordinal,
            owner_index,
            attribution,
            anonymous,
            target_declaration,
            item,
        } = self;
        let mut value = json!(self);
        value["gates"] = json!(gates);
        value["ordinal"] = json!(ordinal);
        value["ownerIndex"] = json!(owner_index);
        value["attribution"] = json!(attribution);
        value["anonymous"] = json!(anonymous);
        value["targetDeclaration"] = json!(
            target_declaration
                .as_ref()
                .map(|(key, sid)| json!([key, sid.as_ref()]))
        );
        value["item"] = json!(item.as_ref().map(|path| json!([path.segments, path.star])));
        value["basis"] = json!(semantic_metadata.basis_fields().map(|(basis, _)| basis));
        value
    }
}

impl super::OwnerCounts {
    fn canonical(&self) -> Value {
        json!([self.lookup_work, self.kinds.iter().collect::<Vec<_>>()])
    }
}
