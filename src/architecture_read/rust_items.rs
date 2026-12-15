//! Resolve the final `Type::item` of an Explore Rust path on the published core's pin.
use super::ArchitectureContext;
use crate::native_records::{Declaration, DocumentKey};
use crate::references::work::Work;
use crate::rules::{
    SemanticStanding,
    inheritance::{TypeBindings, TypeId, rust_headers, usable},
};
use crate::store::EvidenceResponse;
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

const WORK_LIMIT: usize = 5_000_000;

impl ArchitectureContext {
    pub(crate) fn rust_associated_items(
        &self,
        response: &EvidenceResponse,
        path: &str,
        rooted: bool,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<BTreeMap<DocumentKey, BTreeSet<String>>> {
        let Some((owner_path, item)) = path.rsplit_once("::") else {
            return Ok(BTreeMap::new());
        };
        let owner_name = owner_path.rsplit("::").next().expect("type segment");
        let mut work = Work::new(WORK_LIMIT);
        let mut step = |units| {
            check()?;
            ensure!(
                work.charge(units),
                "bounded_work: Explore Rust associated items"
            );
            Ok(())
        };
        let crates = self.core.rust_crates();
        let root = |key: &DocumentKey| crates.root(key).map(|(root, _)| root);
        // A bare Type::item is relative to any proved module. With explicit module
        // segments (or `crate::`), use precisely the module prefixes of #1671.
        let owner_keys = if !rooted && owner_name == owner_path {
            None
        } else {
            Some(crates.module_path_keys(owner_path, &mut || step(1))?)
        };
        let mut owner_documents = BTreeSet::new();
        let mut owner_crates = BTreeSet::new();
        for key in
            response.rust_named_item_documents(self.pin(), owner_name, true, &mut || step(1))?
        {
            if let Some(root) = root(&key)
                && owner_keys
                    .as_ref()
                    .is_none_or(|keys| keys.contains_key(&key.path))
            {
                owner_crates.insert(root);
                owner_documents.insert(key);
            }
        }
        if owner_documents.is_empty() {
            return Ok(BTreeMap::new());
        }

        let current = |key: &DocumentKey| {
            self.core
                .semantic_standing()
                .get(&(key.language.clone(), key.path.clone()))
                .is_some_and(|standing| *standing >= SemanticStanding::Partial)
        };
        let inventory = self.core.document_keys();
        let mut active_crates = BTreeSet::new();
        for key in inventory {
            step(1)?;
            if let Some(root) = root(key).filter(|root| owner_crates.contains(root))
                && current(key)
            {
                active_crates.insert(root);
            }
        }
        if active_crates.is_empty() {
            return Ok(BTreeMap::new());
        }
        owner_documents.retain(|key| root(key).is_some_and(|root| active_crates.contains(root)));
        // Only files with a declaration named `item` can contribute an impl. Retain the
        // actual type documents too, even if the impl or its anchor is in another file.
        let mut needed = owner_documents.clone();
        for key in response.rust_named_item_documents(self.pin(), item, false, &mut || step(1))? {
            if root(&key).is_some_and(|root| active_crates.contains(root)) && current(&key) {
                needed.insert(key);
            }
        }
        let documents =
            response
                .architecture_rust_item_inputs(self.pin(), &needed, inventory, &mut || step(1))?;
        let mut declarations = BTreeMap::<usize, BTreeMap<&str, u32>>::new();
        let mut parameters = BTreeMap::<TypeId, usize>::new();
        let mut files = Vec::with_capacity(documents.len());
        for doc in &documents {
            step(doc.declarations.len() + doc.file.text.len().div_ceil(64))?;
            let doc_index = inventory
                .binary_search(&doc.key)
                .ok()
                .context("store_unavailable: Rust item document absent from published core")?;
            let doc_id = u32::try_from(doc_index)?;
            let mut index = BTreeMap::new();
            for (i, declaration) in doc.declarations.iter().enumerate() {
                step(1)?;
                index.insert(declaration.syntax_id.as_str(), u32::try_from(i)?);
            }
            let headers = rust_headers(doc, &index, Some(item), &mut || step(1))?;
            if owner_documents.contains(&doc.key) {
                for &(i, count) in &headers.parameters {
                    let declaration = &doc.declarations[i as usize];
                    step(1 + declaration.ancestors.len())?;
                    if declaration.name.as_deref() == Some(owner_name)
                        && module_item(declaration)
                        && owner_keys.as_ref().is_none_or(|keys| {
                            keys[&doc.key.path].contains(&module_item_key(declaration, owner_name))
                        })
                    {
                        declarations
                            .entry(doc_index)
                            .or_default()
                            .insert(&declaration.syntax_id, i);
                        parameters.insert((doc_id, i), count);
                    }
                }
            }
            files.push((doc, doc_id, headers));
        }
        let mut matches = BTreeMap::<DocumentKey, BTreeSet<String>>::new();
        for (doc, doc_id, headers) in files {
            step(1 + doc.semantic.anchors.len())?;
            if headers.members.is_empty() {
                continue;
            }
            let type_id = |target, sid: &str| {
                // An impl, even with a correct binding, contributes only to its own crate.
                let target_root = root(inventory.get(target)?);
                if target_root != root(&doc.key) {
                    return None;
                }
                let declaration = *declarations.get(&target)?.get(sid)?;
                Some((u32::try_from(target).ok()?, declaration))
            };
            let mut ranges = BTreeSet::<(usize, usize)>::new();
            for (i, bounds) in &headers.traits {
                step(1)?;
                if bounds.is_some()
                    && parameters.contains_key(&(doc_id, *i))
                    && let Some(members) = headers.members.get(i)
                {
                    ranges.extend(members);
                }
            }
            if usable(doc) {
                let bindings = TypeBindings::new(doc);
                for header in &headers.impls {
                    let declaration = &doc.declarations[header.declaration as usize];
                    step(1 + declaration.ancestors.len())?;
                    if let Some(members) = headers.members.get(&header.declaration)
                        && header.is_inherent()
                        && module_item(declaration)
                        && bindings.impl_self(header, &type_id, &parameters).is_some()
                    {
                        ranges.extend(members);
                    }
                }
            }
            for declaration in &doc.declarations {
                step(1)?;
                if declaration.name.as_deref() == Some(item)
                    && ranges.contains(&(declaration.range.start, declaration.range.end))
                {
                    matches
                        .entry(doc.key.clone())
                        .or_default()
                        .insert(declaration.syntax_id.clone());
                }
            }
        }
        Ok(matches)
    }
}

fn module_item(declaration: &Declaration) -> bool {
    declaration
        .ancestors
        .iter()
        .all(|ancestor| matches!(ancestor.kind.as_str(), "module" | "namespace"))
}

/// The only possible stable key of a directly declared item through inline modules.
fn module_item_key(declaration: &Declaration, name: &str) -> String {
    let mut key = declaration.document.path.clone();
    for ancestor in &declaration.ancestors {
        if ancestor.kind == "namespace" {
            key.push_str("::");
            key.push_str(ancestor.name.as_deref().unwrap_or_default());
        }
    }
    key.push_str("::");
    key.push_str(name);
    key
}
