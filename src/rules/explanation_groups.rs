//! The evaluation's unsampled counts for a single explanation, and their public pages.
use super::evaluate;
use crate::native_evidence::Range;
use crate::references::{
    DocumentInput, RangeIndex, RelationKind,
    declaration_owners::{Attribution, OwnerCounts},
    work::Work,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::cmp::Reverse;

pub(crate) const GROUP_LIMIT: usize = 20;
const OWNER_BUDGET: &str = "bounded_work: reference owner lookup";

pub(crate) struct ExplanationGroups<'a> {
    arguments: &'a Value,
    doc: Option<&'a DocumentInput>,
    counts: [OwnerCounts; 2],
    work: Work,
    // Reference sites already have owners in the core. Only endpoint calls need a range
    // lookup here, since they come from the separate interface extraction.
    endpoint_ranges: Option<RangeIndex<'a>>,
}

impl<'a> ExplanationGroups<'a> {
    pub(crate) fn new(arguments: &'a Value, doc: Option<&'a DocumentInput>, limit: usize) -> Self {
        Self {
            arguments,
            doc,
            counts: Default::default(),
            work: Work::new(limit),
            endpoint_ranges: None,
        }
    }

    fn selects(&self, row: &Value) -> bool {
        row["rule"] == self.arguments["rule"]
            && row["target"] == self.arguments["target"]
            && row["destination"] == self.arguments["destination"]
    }

    pub(super) fn record_row(&mut self, test: bool, row: &Value, counts: Option<&OwnerCounts>) {
        if let Some(counts) = counts.filter(|_| self.selects(row)) {
            self.counts[usize::from(test)].merge(counts);
        }
    }

    pub(super) fn record_calls<'r>(
        &mut self,
        test: bool,
        row: &Value,
        ranges: impl Iterator<Item = &'r Range>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        if !self.selects(row) {
            return Ok(());
        }
        let doc = self
            .doc
            .context("store_unavailable: group document absent")?;
        if self.endpoint_ranges.is_none() {
            self.endpoint_ranges = Some(RangeIndex::new(
                doc.declarations.iter().map(|d| &d.range),
                &mut self.work,
                check,
            )?);
        }
        let index = self.endpoint_ranges.as_ref().expect("built");
        let counts = &mut self.counts[usize::from(test)];
        for range in ranges {
            check()?;
            let owner = Attribution::at(doc, index, Some(range), &mut self.work, check)?;
            counts.record(owner, RelationKind::Call);
        }
        Ok(())
    }

    pub(crate) fn explain(
        self,
        evaluated: Value,
        limit: Option<usize>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<Value> {
        let arguments = self.arguments;
        let payload = evaluate::explain(
            evaluated,
            arguments["rule"]
                .as_str()
                .context("invalid_request: rule")?,
            arguments.get("target").context("invalid_request: target")?,
            arguments.get("destination"),
            check,
        )?;
        let offset = arguments.get("offset").map_or(Ok(0), |value| {
            crate::json_integer::uint(value).context("invalid_request: offset")
        })?;
        self.pages(payload, offset, limit, check)
    }

    fn pages(
        mut self,
        mut payload: Value,
        offset: u64,
        limit: Option<usize>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Value> {
        // The previous grouping budget charged one interval build, and one lookup for
        // each ranged site in each selected row. Endpoint rows have paid these charges
        // during evaluation; other rows reuse the work recorded with their counts.
        let doc = self.doc;
        if self.endpoint_ranges.is_none() && self.counts.iter().any(|c| c.lookup_work > 0) {
            let doc = doc.context("store_unavailable: group document absent")?;
            ensure!(self.work.charge(2 * doc.declarations.len()), OWNER_BUDGET);
            for counts in &self.counts {
                ensure!(self.work.charge(counts.lookup_work), OWNER_BUDGET);
            }
        }
        let declarations = doc.map_or(&[][..], |doc| doc.declarations.as_slice());
        let mut named = false;
        for owner in self.counts.iter().flat_map(|c| c.kinds.keys().flatten()) {
            check()?;
            let declaration = declarations
                .get(*owner as usize)
                .context("store_unavailable: grouped rule declaration absent")?;
            named |= declaration.name.is_some();
        }
        // Charge the key map even if the named group is outside the current page.
        let keys = if named {
            let doc = doc.context("store_unavailable: group document absent")?;
            crate::symbol_lookup::keys_checked_metered(
                &doc.key.path,
                &doc.key.language,
                &doc.file.text,
                declarations,
                check,
                &mut |units| {
                    ensure!(
                        self.work.charge(units),
                        "bounded_work: declaration group stable lookup keys"
                    );
                    Ok(())
                },
            )?
            .unwrap_or_default()
        } else {
            Default::default()
        };
        let newlines = doc.map_or_else(Vec::new, |doc| {
            doc.file
                .text
                .bytes()
                .enumerate()
                .filter_map(|(i, b)| (b == b'\n').then_some(i))
                .collect::<Vec<_>>()
        });

        let limit = limit.unwrap_or(GROUP_LIMIT).min(GROUP_LIMIT);
        let mut max_groups = 0;
        for (field, counts) in ["instances", "testOnly"].into_iter().zip(self.counts) {
            for row in payload[field]
                .as_array_mut()
                .context("store_unavailable: rules rows absent")?
            {
                check()?;
                let mut groups: Vec<_> = counts
                    .kinds
                    .iter()
                    .map(|(owner, kinds)| (owner.map(|index| &declarations[index as usize]), kinds))
                    .collect();
                let total: usize = groups.iter().map(|(_, kinds)| kinds.total()).sum();
                ensure!(
                    row["referenceCount"].as_u64() == Some(total as u64),
                    "store_unavailable: incomplete grouped rule evidence"
                );
                // Sort the whole population before paging. File attribution comes last
                // on ties, then syntax ID breaks ties at the same source position.
                groups.sort_by_key(|(declaration, kinds)| {
                    (
                        Reverse(kinds.total()),
                        declaration.map_or(usize::MAX, |d| d.range.start),
                        declaration.map(|d| d.syntax_id.as_str()),
                    )
                });
                let group_count = groups.len();
                max_groups = max_groups.max(group_count);
                let start = offset.min(group_count as u64) as usize;
                let end = (start + limit).min(group_count);
                let mut shown = 0;
                let mut page = Vec::new();
                for &(declaration, kinds) in &groups[start..end] {
                    let doc = doc.context("store_unavailable: group document absent")?;
                    let declaration = declaration.map(|d| {
                        let names: Vec<_> = d
                            .ancestors
                            .iter()
                            .filter_map(|key| key.name.as_deref())
                            .chain(d.name.as_deref())
                            .collect();
                        json!({
                            "syntaxId": d.syntax_id, "name": d.name, "qualifiedName": names.join("::"),
                            "document": doc.key, "range": d.range,
                            "stableLookupKey": d.name.as_ref().and_then(|_| keys.get(&d.syntax_id)),
                            "lines": {
                                "start": newlines.partition_point(|&p| p < d.range.start) + 1,
                                "end": newlines.partition_point(|&p| p < d.range.end.saturating_sub(1)) + 1
                            }
                        })
                    });
                    shown += kinds.total();
                    page.push(json!({
                        "attribution": if declaration.is_some() { "declaration" } else { "file" },
                        "document": doc.key, "declaration": declaration,
                        "destination": row["destination"], "destinationLayer": row["destinationLayer"],
                        "referenceCount": kinds.total(), "kindCounts": kinds
                    }));
                }
                row["declarationGroups"] = json!({
                    "groups": page, "groupLimit": GROUP_LIMIT,
                    "offset": offset, "nextOffset": (end < group_count).then_some(end),
                    "totalGroups": group_count, "omittedGroups": group_count - page.len(),
                    "referenceCount": total, "omittedReferences": total - shown
                });
            }
        }
        ensure!(offset <= max_groups as u64, "range_too_large: group offset");
        let next = offset + limit as u64;
        payload["page"] = json!({"offset":offset,"nextOffset":(next < max_groups as u64).then_some(next),"total":max_groups});
        payload["groupBy"] = json!("declaration");
        Ok(payload)
    }
}

#[cfg(test)]
#[path = "explanation_groups_tests.rs"]
mod tests;
