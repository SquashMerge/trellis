//! #1982: the calls whose external target may be a declaration of the snapshot. Their binding
//! is no proof that they go elsewhere.
use crate::{
    architecture_inputs::{SemanticOutcome, Snapshot},
    native_records::verified_callee_lookup,
    own_names::{Checkout, Family, KINDS, Own, OwnNames},
    references::{DocumentInput, work::Work},
};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

struct Declared<'a> {
    snapshot: &'a Snapshot,
    documents: HashMap<(&'a str, &'a str), &'a DocumentInput>,
    /// The places of the declarations with a lookup name: document and declaration.
    by_name: HashMap<&'a str, Vec<(usize, usize)>>,
}

impl Checkout for Declared<'_> {
    fn declarations(
        &mut self,
        family: Family,
        name: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Vec<Own>> {
        let mut found = Vec::new();
        for (document, at) in self.by_name.get(name).into_iter().flatten() {
            check()?;
            let document = &self.snapshot.documents[*document];
            if !family.languages().contains(&document.key.language.as_str()) {
                continue;
            }
            let d = &document.declarations[*at];
            // The innermost `impl` block around it.
            let mut implementation: Option<std::ops::Range<usize>> = None;
            if d.ancestors.iter().any(|key| key.kind == "implementation") {
                for block in &document.declarations {
                    check()?;
                    if block.kind == "implementation"
                        && block.range.start <= d.range.start
                        && block.range.end >= d.range.end
                        && implementation
                            .as_ref()
                            .is_none_or(|found| found.start <= block.range.start)
                    {
                        implementation = Some(block.range.start..block.range.end);
                    }
                }
            }
            found.push(Own {
                path: document.key.path.clone(),
                language: document.key.language.clone(),
                kind: d.kind.clone(),
                name: d.name.clone().unwrap_or_default(),
                range: d.range.start..d.range.end,
                around: d
                    .ancestors
                    .iter()
                    .map(|key| (key.kind.clone(), key.name.clone()))
                    .collect(),
                implementation,
            });
        }
        Ok(found)
    }

    fn manifests(&mut self) -> Result<BTreeMap<String, Vec<u8>>> {
        let manifests = self.snapshot.manifests.iter();
        Ok(manifests
            .filter_map(|manifest| Some((manifest.path.clone(), manifest.bytes.clone()?)))
            .collect())
    }

    fn source(&mut self, own: &Own) -> Result<Rc<[u8]>> {
        let document = self.documents.get(&(&*own.language, &*own.path));
        let document = document.context("store_unavailable: rules declaration source absent")?;
        Ok(document.file.text.as_bytes().into())
    }
}

/// The IDs of the calls in `documents` with such a target.
pub(super) fn uncertain_calls<'a>(
    snapshot: &'a Snapshot,
    documents: &[&'a DocumentInput],
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<HashSet<&'a str>> {
    let mut by_name: HashMap<_, Vec<_>> = HashMap::new();
    for (document, input) in snapshot.documents.iter().enumerate() {
        check()?;
        ensure!(
            work.charge(input.declarations.len()),
            "bounded_work: rules selection budget"
        );
        for (at, d) in input.declarations.iter().enumerate() {
            if let Some(name) = d.lookup_key.as_deref()
                && KINDS.contains(&d.kind.as_str())
            {
                by_name.entry(name).or_default().push((document, at));
            }
        }
    }
    let mut names = OwnNames::new(Declared {
        snapshot,
        documents: snapshot
            .documents
            .iter()
            .map(|document| ((&*document.key.language, &*document.key.path), document))
            .collect(),
        by_name,
    });
    let mut uncertain = HashSet::new();
    for document in documents {
        let mut external = HashMap::new();
        for anchor in &document.semantic.anchors {
            if let (Some(call), SemanticOutcome::External(Some(name))) =
                (&anchor.call_id, &anchor.outcome)
            {
                external.insert(call.as_str(), name);
            }
        }
        if external.is_empty() {
            continue;
        }
        for call in &document.calls {
            let Some(name) = external.get(call.id.as_str()) else {
                continue;
            };
            let mut step = || -> Result<()> {
                check()?;
                ensure!(work.charge(1), "bounded_work: rule constraint budget");
                Ok(())
            };
            step()?;
            let text = &document.file.text;
            let called = verified_callee_lookup(&document.key.language, call, text);
            // A call without a measured name can't rule out any.
            if match called {
                Some(called) => names.may_be_own(name, &called, &mut step)?,
                None => names.may_be_own(name, "", &mut step)?,
            } {
                uncertain.insert(call.id.as_str());
            }
        }
    }
    Ok(uncertain)
}
