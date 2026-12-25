//! Declaration attribution for grouped rules explanations, independent of the public site owner.
use super::{DocumentInput, KindCounts, RangeIndex, RelationKind, Work};
use crate::closures::is_unnamed_function;
use crate::native_evidence::{Declaration, Range};
use crate::native_records::Key;
use anyhow::Result;
use std::collections::BTreeMap;

/// `unnamed` are the unnamed `function` expressions around the site, by depth.
fn eligible(declaration: &Declaration, unnamed: &BTreeMap<usize, &Key>) -> bool {
    match declaration.kind.as_str() {
        "function" | "method" | "type" => true,
        "namespace" | "implementation" | "alias" | "variable" => declaration
            .ancestors
            .iter()
            .enumerate()
            .all(|(depth, key)| {
                matches!(key.kind.as_str(), "module" | "namespace")
                    || unnamed.get(&depth) == Some(&key)
            }),
        _ => false,
    }
}

/// A declaration index is local to the source, whose native declarations are in stored order.
/// A missing or ambiguous enclosing declaration is file attribution.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub(crate) struct Attribution {
    owner: Option<u32>,
    lookup_work: usize,
}

impl Attribution {
    pub(super) fn of(
        doc: &DocumentInput,
        candidates: &[usize],
        lookup_work: usize,
    ) -> Result<Self> {
        let unnamed = candidates
            .iter()
            .map(|&index| &doc.declarations[index])
            .filter(|d| is_unnamed_function(d))
            .map(|d| (d.ancestors.len(), &d.key))
            .collect();
        let candidates: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|&index| eligible(&doc.declarations[index], &unnamed))
            .collect();
        let winner = candidates.iter().copied().min_by_key(|&index| {
            let d = &doc.declarations[index];
            (
                d.range.end - d.range.start,
                std::cmp::Reverse(d.ancestors.len()),
                index,
            )
        });
        let owner = winner.filter(|&winner| {
            let best = &doc.declarations[winner];
            // Equal range and depth is ambiguous regardless of kind. The runner-up
            // alone is not enough: a different interval of the same width can precede a tie.
            !candidates.iter().any(|&index| {
                let d = &doc.declarations[index];
                index != winner
                    && d.range == best.range
                    && d.ancestors.len() == best.ancestors.len()
            })
        });
        Ok(Self {
            owner: owner.map(u32::try_from).transpose()?,
            lookup_work,
        })
    }

    pub(crate) fn at(
        doc: &DocumentInput,
        ranges: &RangeIndex<'_>,
        range: Option<&Range>,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let Some(range) = range else {
            return Ok(Self::default());
        };
        let before = work.used;
        let candidates = ranges.enclosing(range.start, range.end, work, check)?;
        Self::of(doc, &candidates, work.used - before)
    }
}

/// Exact unsampled counts. Keep the lookup charge so an explain can apply its own
/// grouping budget to just the sites in its selected rows, even on a reused core.
#[derive(Clone, Debug, Default)]
pub(crate) struct OwnerCounts {
    pub(crate) kinds: BTreeMap<Option<u32>, KindCounts>,
    pub(crate) lookup_work: usize,
}

impl OwnerCounts {
    pub(crate) fn record(&mut self, attribution: Attribution, kind: RelationKind) {
        self.kinds.entry(attribution.owner).or_default().add(kind);
        self.lookup_work = self.lookup_work.saturating_add(attribution.lookup_work);
    }

    pub(crate) fn merge(&mut self, other: &Self) {
        for (&owner, kinds) in &other.kinds {
            self.kinds.entry(owner).or_default().merge(kinds);
        }
        self.lookup_work = self.lookup_work.saturating_add(other.lookup_work);
    }
}
