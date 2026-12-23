//! The measured native facts of a join, their anchors, and the composed join.
#[cfg(test)]
use super::work::complexity_work;
#[cfg(feature = "test-support")]
use super::work::count_publication_work;
use crate::{native_evidence as native, native_ids, semantic_evidence as semantic};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

/// Per-document anchor candidates and capability families.
pub(crate) type AnchorParts = (
    BTreeMap<(usize, usize, semantic::JoinKind), BTreeSet<String>>,
    BTreeMap<semantic::JoinKind, native::MeasurementSupport>,
);

pub(super) type AnchorKey = (native::DocumentKey, usize, usize, semantic::JoinKind);
/// An `AnchorKey` whose document is its rank among the artifact's interned documents.
type RankedAnchor = (usize, usize, usize, semantic::JoinKind);
/// A symbol's join identity: its raw spelling and its scope document, which is the containing
/// document of a `local ` symbol, the crate root of a Cargo-target-scoped one (#394), and
/// `None` for a global one.
pub(super) type ScopedKey = (String, Option<native::DocumentKey>);

/// Import-local native indexes. Distinct native identities, not raw-claim counts,
/// determine exactness and ambiguity.
#[derive(Clone)]
pub struct MeasuredFacts<'a> {
    pub(super) native: &'a native::Artifact,
    pub(super) sources: BTreeMap<native::DocumentKey, &'a str>,
    pub(super) documents: BTreeMap<native::DocumentKey, &'a native::Document>,
    candidates: BTreeMap<AnchorKey, BTreeSet<String>>,
    pub(super) declarations: BTreeMap<String, Vec<&'a native::Declaration>>,
    pub(super) declaration_names:
        BTreeMap<(native::DocumentKey, usize, usize, String), Vec<&'a native::Declaration>>,
    pub(super) declaration_keys:
        BTreeMap<(native::DocumentKey, Vec<u8>), Vec<&'a native::Declaration>>,
    pub(super) by_document: BTreeMap<native::DocumentKey, Vec<&'a native::Declaration>>,
    pub(super) calls: BTreeMap<String, Vec<&'a native::Call>>,
    pub(super) references: BTreeMap<String, Vec<&'a native::Reference>>,
    support: BTreeMap<(native::DocumentKey, semantic::JoinKind), &'a native::MeasurementSupport>,
}

/// The measured anchor index of a native artifact: what `MeasuredFacts` and a staged document
/// group share. The per-declaration name, key and document indexes are `MeasuredFacts`' own.
struct MeasuredAnchors<'a> {
    sources: BTreeMap<native::DocumentKey, &'a str>,
    documents: BTreeMap<native::DocumentKey, &'a native::Document>,
    /// The interned documents, in key order: `candidates` names a document by its rank here.
    ranks: Vec<native::DocumentKey>,
    candidates: BTreeMap<RankedAnchor, BTreeSet<String>>,
    declarations: BTreeMap<String, Vec<&'a native::Declaration>>,
    calls: BTreeMap<String, Vec<&'a native::Call>>,
    references: BTreeMap<String, Vec<&'a native::Reference>>,
    support: BTreeMap<(native::DocumentKey, semantic::JoinKind), &'a native::MeasurementSupport>,
}

impl<'a> MeasuredFacts<'a> {
    pub(super) fn reference_gap(&self, anchor: &semantic::MeasuredAnchor) -> Result<ReferenceGap> {
        let document = self
            .documents
            .get(&anchor.document)
            .context("missing reference gap source")?;
        let family = self
            .support
            .get(&(anchor.document.clone(), semantic::JoinKind::Reference))
            .copied();
        let gaps = family.map(RangeIndex::of_gaps).unwrap_or_default();
        reference_gap(&self.native.revision.id, document, family, &gaps, anchor)
    }

    pub fn new(
        native: &'a native::Artifact,
        sources: &'a BTreeMap<native::DocumentKey, Vec<u8>>,
    ) -> Result<Self> {
        let MeasuredAnchors {
            sources,
            documents,
            ranks,
            candidates,
            declarations,
            calls,
            references,
            support,
        } = Self::anchors(native, sources)?;
        let candidates = candidates
            .into_iter()
            .map(|((rank, start, end, kind), ids)| ((ranks[rank].clone(), start, end, kind), ids))
            .collect();
        let mut declaration_names: BTreeMap<_, Vec<&native::Declaration>> = BTreeMap::new();
        let mut declaration_keys: BTreeMap<_, Vec<&native::Declaration>> = BTreeMap::new();
        let mut by_document: BTreeMap<_, Vec<&native::Declaration>> = BTreeMap::new();
        for d in &native.declarations {
            by_document
                .entry((*d.document).clone())
                .or_default()
                .push(d);
            declaration_keys
                .entry((
                    (*d.document).clone(),
                    native_ids::canonical(&serde_json::to_value(&d.key)?),
                ))
                .or_default()
                .push(d);
            if let (Some(range), Some(name)) = (&d.name_range, &d.name) {
                declaration_names
                    .entry(((*d.document).clone(), range.start, range.end, name.clone()))
                    .or_default()
                    .push(d);
            }
        }
        Ok(Self {
            native,
            sources,
            documents,
            candidates,
            declarations,
            declaration_names,
            declaration_keys,
            by_document,
            calls,
            references,
            support,
        })
    }

    /// The anchor candidates and capability families of `document` alone, without building the
    /// per-record indexes a document group keeps itself.
    pub(crate) fn anchor_parts(
        native: &'a native::Artifact,
        sources: &'a BTreeMap<native::DocumentKey, Vec<u8>>,
        document: &native::DocumentKey,
    ) -> Result<AnchorParts> {
        let anchors = Self::anchors(native, sources)?;
        let rank = anchors.ranks.binary_search(document).ok();
        Ok(Self::parts(
            anchors.candidates,
            anchors.support,
            rank,
            document,
        ))
    }

    fn anchors(
        native: &'a native::Artifact,
        sources: &'a BTreeMap<native::DocumentKey, Vec<u8>>,
    ) -> Result<MeasuredAnchors<'a>> {
        // Bounded S counts its destination index where it builds one (#620); an in-memory
        // anchor table over a non-destination revision is original work.
        #[cfg(feature = "test-support")]
        count_publication_work(|work| {
            if work.destination_revision != native.revision.id {
                work.original_index_builds += 1;
            }
        });
        let mut documents = BTreeMap::new();
        let mut source_text = BTreeMap::new();
        for doc in &native.revision.documents {
            let bytes = sources
                .get(&doc.key)
                .context("missing authenticated native source")?;
            ensure!(
                bytes.len() == doc.byte_length
                    && native_ids::digest(b"", bytes) == doc.content_hash,
                "native source hash mismatch"
            );
            let text = std::str::from_utf8(bytes).context("non-UTF8 native source")?;
            source_text.entry(doc.key.clone()).or_insert(text);
            documents.entry(doc.key.clone()).or_insert(doc);
        }
        // Every document a record or the revision names, interned to its rank in key order:
        // ordering anchors by rank is ordering them by document key, without a key copy or
        // comparison per record.
        let mut keys: Vec<&native::DocumentKey> =
            native.revision.documents.iter().map(|d| &d.key).collect();
        let named = native
            .declarations
            .iter()
            .map(|d| &*d.document)
            .chain(native.calls.iter().map(|c| &*c.document))
            .chain(native.references.iter().map(|r| &*r.document));
        for document in named {
            if keys.last() != Some(&document) {
                keys.push(document);
            }
        }
        keys.sort_unstable();
        keys.dedup();
        let mut last = 0;
        let mut rank = |document: &native::DocumentKey| -> usize {
            if keys.get(last) != Some(&document) {
                last = keys
                    .binary_search(&document)
                    .expect("every record document is interned");
            }
            last
        };
        let mut declarations: BTreeMap<String, Vec<&native::Declaration>> = BTreeMap::new();
        let mut calls: BTreeMap<String, Vec<&native::Call>> = BTreeMap::new();
        let mut references: BTreeMap<String, Vec<&native::Reference>> = BTreeMap::new();
        let mut anchors: BTreeMap<RankedAnchor, BTreeSet<String>> = BTreeMap::new();
        let mut insert = |doc: usize, range: &native::Range, kind, id: &str| {
            anchors
                .entry((doc, range.start, range.end, kind))
                .or_default()
                .insert(id.to_owned());
        };
        // Each document's root module declarations: their count and the first one's ID (#1235).
        let mut root_modules: BTreeMap<usize, (usize, &str)> = BTreeMap::new();
        for d in &native.declarations {
            declarations.entry(d.syntax_id.clone()).or_default().push(d);
            if semantic::is_root_module(d) {
                root_modules
                    .entry(rank(&d.document))
                    .or_insert((0, &d.syntax_id))
                    .0 += 1;
            }
            if let Some(range) = &d.name_range {
                insert(
                    rank(&d.document),
                    range,
                    semantic::JoinKind::DeclarationName,
                    &d.syntax_id,
                );
            }
        }
        for c in &native.calls {
            calls.entry(c.id.clone()).or_default().push(c);
            let doc = rank(&c.document);
            if let Some(range) = &c.callee_range {
                insert(doc, range, semantic::JoinKind::Callee, &c.id);
            }
            insert(doc, &c.range, semantic::JoinKind::Invocation, &c.id);
        }
        for r in &native.references {
            references.entry(r.id.clone()).or_default().push(r);
            insert(
                rank(&r.document),
                &r.range,
                semantic::JoinKind::Reference,
                &r.id,
            );
        }
        let texts: Vec<Option<&str>> = keys
            .iter()
            .map(|key| source_text.get(*key).copied())
            .collect();
        let mut raw_ranges: BTreeMap<_, Vec<(usize, usize)>> = BTreeMap::new();
        // Each anchor keeps, in place, the candidates compatible with its spelling.
        for ((rank, start, end, kind), ids) in anchors.iter_mut() {
            let document = keys[*rank];
            raw_ranges
                .entry((*rank, *kind))
                .or_default()
                .push((*start, *end));
            #[cfg(test)]
            complexity_work(|work| work.native_gap_index_records += 1);
            let spelling = texts[*rank].and_then(|source| source.get(*start..*end));
            let lookup = if *kind == semantic::JoinKind::Reference {
                spelling.and_then(|s| native::lookup(&document.language, s).ok())
            } else {
                None
            };
            ids.retain(|id| {
                #[cfg(test)]
                complexity_work(|work| work.native_candidates += 1);
                match kind {
                    semantic::JoinKind::DeclarationName => {
                        declarations.get(id).is_some_and(|rows| {
                            rows.iter()
                                .any(|d| *d.document == *document && d.name.as_deref() == spelling)
                        })
                    }
                    semantic::JoinKind::Callee => calls.get(id).is_some_and(|rows| {
                        rows.iter()
                            .any(|c| *c.document == *document && c.spelling.as_deref() == spelling)
                    }),
                    semantic::JoinKind::Invocation => calls.get(id).is_some_and(|rows| {
                        rows.iter().any(|c| {
                            *c.document == *document
                                && c.range.start == *start
                                && c.range.end == *end
                        })
                    }),
                    semantic::JoinKind::Reference => references.get(id).is_some_and(|rows| {
                        rows.iter().any(|r| {
                            *r.document == *document
                                && spelling == Some(r.spelling.as_str())
                                && lookup.as_deref() == Some(r.lookup_key.as_str())
                        })
                    }),
                }
            });
        }
        // A whole-document Rust module definition names its document's one root module
        // (owner ruling 2026-11-19, #1235). The anchor is no measured name range, so it takes
        // no part in the spelling filter or the gap contradiction check above.
        for (rank, (count, id)) in root_modules {
            let length = texts[rank].map_or(0, str::len);
            if let Some(range) =
                semantic::whole_document_module_anchor(&keys[rank].language, length, count)
            {
                anchors
                    .entry((
                        rank,
                        range.start,
                        range.end,
                        semantic::JoinKind::DeclarationName,
                    ))
                    .or_default()
                    .insert(id.to_owned());
            }
        }
        let candidates = anchors;
        for ranges in raw_ranges.values_mut() {
            ranges.sort_unstable();
            let mut min_end = usize::MAX;
            for (_, end) in ranges.iter_mut().rev() {
                #[cfg(test)]
                complexity_work(|work| work.native_gap_index_records += 1);
                min_end = min_end.min(*end);
                *end = min_end;
            }
        }
        let mut support = BTreeMap::new();
        let mut seen_reports = BTreeSet::new();
        for report in &native.capability_reports {
            if report.revision_id != native.revision.id
                || !seen_reports.insert(report.document.clone())
            {
                continue;
            }
            for family in &report.families {
                let kind = match family.kind {
                    native::MeasurementKind::DeclarationName => semantic::JoinKind::DeclarationName,
                    native::MeasurementKind::Callee => semantic::JoinKind::Callee,
                    native::MeasurementKind::Invocation => semantic::JoinKind::Invocation,
                    native::MeasurementKind::Reference => semantic::JoinKind::Reference,
                };
                // Preserve the first report/family selected by the former vector lookup.
                support
                    .entry((report.document.clone(), kind))
                    .or_insert(family);
            }
        }
        for ((document, kind), family) in &support {
            let source = source_text.get(document).context("missing anchor bytes")?;
            for gap in &family.gaps {
                ensure!(
                    gap.range.start < gap.range.end
                        && source.get(gap.range.start..gap.range.end).is_some(),
                    "invalid native capability gap"
                );
                #[cfg(test)]
                complexity_work(|work| work.native_gap_queries += 1);
                let contradicts = keys
                    .binary_search(&document)
                    .ok()
                    .and_then(|rank| raw_ranges.get(&(rank, *kind)))
                    .is_some_and(|ranges| {
                        let first = ranges.partition_point(|(start, _)| {
                            #[cfg(test)]
                            complexity_work(|work| work.native_gap_query_records += 1);
                            *start < gap.range.start
                        });
                        ranges.get(first).is_some_and(|(_, min_end)| {
                            #[cfg(test)]
                            complexity_work(|work| work.native_gap_query_records += 1);
                            *min_end <= gap.range.end
                        })
                    });
                ensure!(
                    !contradicts,
                    "native capability gap contradicts measured candidates"
                );
            }
        }
        let documents_by_rank = keys.into_iter().cloned().collect();
        Ok(MeasuredAnchors {
            sources: source_text,
            documents,
            ranks: documents_by_rank,
            candidates,
            declarations,
            calls,
            references,
            support,
        })
    }

    pub(super) fn declaration(&self, id: &str) -> Option<&'a native::Declaration> {
        self.declarations
            .get(id)
            .and_then(|rows| rows.first().copied())
    }

    pub(super) fn call(&self, id: &str) -> Option<&'a native::Call> {
        self.calls.get(id).and_then(|rows| rows.first().copied())
    }

    pub(super) fn reference(&self, id: &str) -> Option<&'a native::Reference> {
        self.references
            .get(id)
            .and_then(|rows| rows.first().copied())
    }

    pub fn join(
        &self,
        document: &native::DocumentKey,
        range: native::Range,
        kind: semantic::JoinKind,
    ) -> Result<semantic::Join> {
        #[cfg(feature = "test-support")]
        count_publication_work(|work| {
            if work.destination_revision == self.native.revision.id
                && work.reused_documents.contains(document)
            {
                work.destination_joins_on_reused_documents += 1;
            }
        });
        let doc = self
            .documents
            .get(document)
            .context("foreign anchor document")?;
        let source = self.sources.get(document).context("missing anchor bytes")?;
        let ids = self
            .candidates
            .get(&(document.clone(), range.start, range.end, kind))
            .into_iter()
            .flat_map(|ids| ids.iter())
            .cloned()
            .collect::<Vec<_>>();
        compose_join(
            &self.native.revision.id,
            doc,
            source,
            ids,
            self.support.get(&(document.clone(), kind)).copied(),
            range,
            kind,
        )
    }

    /// The anchor candidates and capability families of one document. A document group keeps
    /// these and serves joins from them.
    fn parts(
        candidates: BTreeMap<RankedAnchor, BTreeSet<String>>,
        support: BTreeMap<
            (native::DocumentKey, semantic::JoinKind),
            &'a native::MeasurementSupport,
        >,
        rank: Option<usize>,
        document: &native::DocumentKey,
    ) -> AnchorParts {
        let candidates = candidates
            .into_iter()
            .filter(|((owner, ..), _)| Some(*owner) == rank)
            .map(|((_, start, end, kind), ids)| ((start, end, kind), ids))
            .collect();
        let support = support
            .into_iter()
            .filter(|((owner, _), _)| owner == document)
            .map(|((_, kind), family)| (kind, family.clone()))
            .collect();
        (candidates, support)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReferenceGap {
    None,
    Contained,
    Crossing,
}

/// How a reference anchor relates to the document's `reference` gaps: contained in one
/// actual gap, else crossing at least one, else neither. One binary search over `gaps`, the
/// family's prebuilt index, rather than a scan per anchor (#1721).
pub(super) fn reference_gap(
    revision: &str,
    document: &native::Document,
    family: Option<&native::MeasurementSupport>,
    gaps: &RangeIndex,
    anchor: &semantic::MeasuredAnchor,
) -> Result<ReferenceGap> {
    ensure!(
        anchor.kind == semantic::JoinKind::Reference
            && anchor.document == document.key
            && anchor.revision_id == revision
            && anchor.content_hash == document.content_hash,
        "reference gap anchor differs from the measured source version"
    );
    let family = family.context("missing native reference measurement family")?;
    if !family.available {
        return Ok(ReferenceGap::None);
    }
    ensure!(
        gaps.len() == family.gaps.len(),
        "reference gap index differs from its family"
    );
    let span = &anchor.range;
    Ok(if gaps.contains(span) {
        ReferenceGap::Contained
    } else if gaps.intersects(span) {
        ReferenceGap::Crossing
    } else {
        ReferenceGap::None
    })
}

/// Ranges sorted by start, with the running two greatest ends, so whether any of them contains
/// or intersects a span, and which one does when only one contains it, is a binary search
/// instead of a scan of every range.
#[derive(Clone, Debug, Default)]
pub(super) struct RangeIndex {
    ranges: Vec<(usize, usize)>,
    max_end: Vec<usize>,
    second_end: Vec<usize>,
}

impl RangeIndex {
    pub(super) fn new(ranges: impl IntoIterator<Item = (usize, usize)>) -> Self {
        Self::from_vec(ranges.into_iter().collect())
    }

    /// An index of the rows of `rows()` that are `Some`, for a metered caller: `inspect` runs
    /// once per row in each pass, kept or not, and `reserve` admits the
    /// index's exact storage before it is allocated. `rows` is walked twice, to count and to
    /// fill, so the storage is allocated once at its final capacity.
    pub(super) fn charged<'r, I>(
        rows: impl Fn() -> I,
        mut inspect: impl FnMut() -> Result<()>,
        reserve: impl FnOnce(u64) -> Result<()>,
    ) -> Result<Self>
    where
        I: Iterator<Item = Option<&'r native::Range>>,
    {
        let mut count = 0usize;
        for row in rows() {
            inspect()?;
            count += usize::from(row.is_some());
        }
        reserve(Self::bytes(count))?;
        // The fill pass is charged and checks cancellation per row, as the count pass does.
        let mut ranges = Vec::with_capacity(count);
        for row in rows() {
            inspect()?;
            if let Some(range) = row {
                ensure!(ranges.len() < count, "blocking rows changed while indexed");
                ranges.push((range.start, range.end));
            }
        }
        ensure!(ranges.len() == count, "blocking rows changed while indexed");
        Ok(Self::from_vec(ranges))
    }

    /// The heap bytes the index actually holds, from its vectors' capacities.
    #[cfg(test)]
    pub(super) fn heap_bytes(&self) -> u64 {
        (self.ranges.capacity() * std::mem::size_of::<(usize, usize)>()
            + (self.max_end.capacity() + self.second_end.capacity()) * std::mem::size_of::<usize>())
            as u64
    }

    fn from_vec(mut ranges: Vec<(usize, usize)>) -> Self {
        ranges.sort_unstable();
        let mut max_end = Vec::with_capacity(ranges.len());
        let mut second_end = Vec::with_capacity(ranges.len());
        let (mut first, mut second) = (0, 0);
        for &(_, end) in &ranges {
            if end >= first {
                (first, second) = (end, first);
            } else {
                second = second.max(end);
            }
            max_end.push(first);
            second_end.push(second);
        }
        Self {
            ranges,
            max_end,
            second_end,
        }
    }

    pub(super) fn of_gaps(family: &native::MeasurementSupport) -> Self {
        Self::new(
            family
                .gaps
                .iter()
                .map(|gap| (gap.range.start, gap.range.end)),
        )
    }

    /// The bytes an index of `count` ranges holds: the sorted ranges and their two running ends.
    pub(super) fn bytes(count: usize) -> u64 {
        (count as u64).saturating_mul(
            (std::mem::size_of::<(usize, usize)>() + 2 * std::mem::size_of::<usize>()) as u64,
        )
    }

    pub(super) fn len(&self) -> usize {
        self.ranges.len()
    }

    /// The last of the ranges whose start satisfies `before`, a prefix predicate.
    fn last_where(&self, mut before: impl FnMut(&(usize, usize)) -> bool) -> Option<usize> {
        let prefix = self.ranges.partition_point(|range| {
            #[cfg(test)]
            complexity_work(|work| work.native_gap_query_records += 1);
            #[cfg(feature = "test-support")]
            super::work::note_gap_range_read();
            before(range)
        });
        prefix.checked_sub(1)
    }

    /// The greatest end among the ranges whose start satisfies `before`, a prefix predicate.
    fn max_end_where(&self, before: impl FnMut(&(usize, usize)) -> bool) -> Option<usize> {
        self.last_where(before).map(|last| self.max_end[last])
    }

    /// Some range `r` has `r.start <= span.start && span.end <= r.end`.
    pub(super) fn contains(&self, span: &native::Range) -> bool {
        self.max_end_where(|(start, _)| *start <= span.start)
            .is_some_and(|end| span.end <= end)
    }

    /// The range that contains `span`, when exactly one does.
    pub(super) fn only_containing(&self, span: &native::Range) -> Option<native::Range> {
        let last = self.last_where(|(start, _)| *start <= span.start)?;
        if self.max_end[last] < span.end || last > 0 && self.second_end[last] >= span.end {
            return None;
        }
        // The running maximum first reaches `span.end` at the one range that does.
        let at = self.max_end.partition_point(|end| {
            #[cfg(test)]
            complexity_work(|work| work.native_gap_query_records += 1);
            #[cfg(feature = "test-support")]
            super::work::note_gap_range_read();
            *end < span.end
        });
        let (start, end) = self.ranges[at];
        Some(native::Range { start, end })
    }

    /// Some range `r` has `intersects(r, span)`.
    pub(super) fn intersects(&self, span: &native::Range) -> bool {
        self.max_end_where(|(start, _)| *start < span.end)
            .is_some_and(|end| span.start < end)
    }
}

pub(super) fn intersects(a: &native::Range, b: &native::Range) -> bool {
    a.start < b.end && b.start < a.end
}

/// Declaration ranges sorted by start over a max-end segment tree, so the declarations that
/// contain a span are found in time proportional to their number, not to the document's.
#[derive(Clone, Debug, Default)]
pub(super) struct ContainmentIndex {
    /// `(start, end, declaration index)`, sorted.
    spans: Vec<(usize, usize, usize)>,
    /// Max end per node of a complete binary tree whose leaves are `spans`, root at 1.
    tree: Vec<usize>,
}

impl ContainmentIndex {
    /// Indexes `ranges`; `containing` reports a range by its position here.
    pub(super) fn new<'r>(ranges: impl IntoIterator<Item = &'r native::Range>) -> Self {
        let mut spans: Vec<(usize, usize, usize)> = ranges
            .into_iter()
            .enumerate()
            .map(|(index, range)| (range.start, range.end, index))
            .collect();
        spans.sort_unstable();
        let leaves = spans.len().max(1).next_power_of_two();
        let mut tree = vec![0; 2 * leaves];
        for (slot, span) in tree[leaves..].iter_mut().zip(&spans) {
            *slot = span.1;
        }
        for node in (1..leaves).rev() {
            tree[node] = tree[2 * node].max(tree[2 * node + 1]);
        }
        Self { spans, tree }
    }

    /// The bytes an index over `count` declarations holds.
    pub(super) fn bytes(count: usize) -> u64 {
        let tree = 2 * count.max(1).next_power_of_two();
        (count as u64)
            .saturating_mul(std::mem::size_of::<(usize, usize, usize)>() as u64)
            .saturating_add((tree as u64).saturating_mul(std::mem::size_of::<usize>() as u64))
    }

    /// Calls `visit` with the position of each range that contains `span`, charging one unit
    /// per tree node visited. The traversal stack is a fixed array: a depth-first walk of a
    /// complete binary tree holds at most one pending sibling per level, and a `usize`-indexed
    /// tree has at most 64 levels below its root.
    pub(super) fn for_each_containing(
        &self,
        span: &native::Range,
        charge: &mut impl FnMut() -> Result<()>,
        mut visit: impl FnMut(usize),
    ) -> Result<()> {
        const DEPTH: usize = usize::BITS as usize + 2;
        let prefix = self
            .spans
            .partition_point(|(start, _, _)| *start <= span.start);
        let mut stack = [(0usize, 0usize, 0usize); DEPTH];
        stack[0] = (1, 0, self.tree.len() / 2);
        let mut depth = 1;
        while depth > 0 {
            depth -= 1;
            let (node, low, high) = stack[depth];
            charge()?;
            if low >= prefix || self.tree[node] < span.end {
                continue;
            }
            if high - low == 1 {
                visit(self.spans[low].2);
                continue;
            }
            ensure!(depth + 2 <= DEPTH, "declaration containment index too deep");
            let middle = low + (high - low) / 2;
            stack[depth] = (2 * node + 1, middle, high);
            stack[depth + 1] = (2 * node, low, middle);
            depth += 2;
        }
        Ok(())
    }

    /// The syntax ID of the unique innermost of `declarations`, the ranges this index was
    /// built from, that contains `span`: strict containing ancestors are discarded, and equal
    /// or incomparable innermost candidates leave no owner. The containing declarations are
    /// streamed twice rather than collected; the only allocation is the returned ID, which
    /// `reserve` admits first.
    pub(super) fn owner(
        &self,
        declarations: &[native::Declaration],
        span: &native::Range,
        mut charge: impl FnMut() -> Result<()>,
        reserve: impl FnOnce(u64) -> Result<()>,
    ) -> Result<Option<String>> {
        let range = |index: usize| &declarations[index].range;
        let length = |index: usize| range(index).end - range(index).start;
        let mut candidate: Option<usize> = None;
        self.for_each_containing(span, &mut charge, |index| {
            if candidate.is_none_or(|current| length(index) < length(current)) {
                candidate = Some(index);
            }
        })?;
        let Some(candidate) = candidate else {
            return Ok(None);
        };
        let inner = range(candidate);
        let mut unique = true;
        self.for_each_containing(span, &mut charge, |index| {
            let outer = range(index);
            if index != candidate
                && !(outer.start <= inner.start && inner.end <= outer.end && outer != inner)
            {
                unique = false;
            }
        })?;
        if !unique {
            return Ok(None);
        }
        let id = &declarations[candidate].syntax_id;
        reserve(id.len() as u64)?;
        Ok(Some(id.clone()))
    }
}

/// The unique innermost of `containing`, declarations that each contain one span: strict
/// containing ancestors are discarded, and equal or incomparable innermost candidates leave
/// no owner.
pub(super) fn innermost<'d>(
    containing: &[&'d native::Declaration],
) -> Option<&'d native::Declaration> {
    let length = |d: &native::Declaration| d.range.end - d.range.start;
    let candidate = containing.iter().copied().reduce(|current, d| {
        if length(d) < length(current) {
            d
        } else {
            current
        }
    })?;
    let contains = |outer: &native::Range, inner: &native::Range| {
        outer.start <= inner.start && inner.end <= outer.end
    };
    containing
        .iter()
        .all(|d| {
            std::ptr::eq(*d, candidate)
                || contains(&d.range, &candidate.range) && d.range != candidate.range
        })
        .then_some(candidate)
}

/// Classifies one anchor from its measured candidates. Shared by the in-memory facts and the
/// staged document groups, so both apply one set of rules.
pub(crate) fn compose_join(
    revision_id: &str,
    doc: &native::Document,
    source: &str,
    ids: Vec<String>,
    support: Option<&native::MeasurementSupport>,
    range: native::Range,
    kind: semantic::JoinKind,
) -> Result<semantic::Join> {
    source
        .get(range.start..range.end)
        .filter(|s| !s.is_empty())
        .context("invalid UTF-8 scalar anchor")?;
    let support = support.context("missing native measurement family")?;
    ensure!(
        support.available || ids.is_empty() && support.gaps.is_empty(),
        "unavailable native family has candidates or gaps"
    );
    let unavailable = if !support.available {
        Some(
            support
                .diagnostic
                .as_deref()
                .context("missing capability diagnostic")?,
        )
    } else {
        support
            .gaps
            .iter()
            .find(|g| {
                #[cfg(feature = "test-support")]
                super::work::note_gap_range_read();
                g.range.start <= range.start && range.end <= g.range.end
            })
            .map(|g| g.diagnostic.as_str())
    };
    let (status, diagnostic) = if ids.len() == 1 {
        (semantic::JoinStatus::Exact, None)
    } else if ids.len() > 1 {
        (
            semantic::JoinStatus::Ambiguous,
            Some("ambiguous_measured_anchor".to_owned()),
        )
    } else if let Some(reason) = unavailable {
        (semantic::JoinStatus::Unsupported, Some(reason.to_owned()))
    } else {
        (
            semantic::JoinStatus::Unmatched,
            Some("unmatched_measured_anchor".to_owned()),
        )
    };
    Ok(semantic::Join {
        anchor: semantic::MeasuredAnchor {
            document: doc.key.clone(),
            revision_id: revision_id.to_owned(),
            content_hash: doc.content_hash.clone(),
            range,
            kind,
        },
        status,
        candidate_ids: ids,
        diagnostic,
    })
}

#[cfg(test)]
mod range_index_tests {
    use super::super::{COMPLEXITY_WORK, ComplexityWork};
    use super::{ContainmentIndex, RangeIndex, innermost, intersects};
    use crate::native_evidence::{Declaration, DeclarationRole, DocumentKey, Header, Key, Range};
    use std::sync::Arc;

    fn declaration(index: usize, range: &Range) -> Declaration {
        Declaration {
            role: DeclarationRole::Production,
            syntax_id: format!("sid:v1:{index}"),
            document: Arc::new(DocumentKey {
                source_set_id: "source".into(),
                language: "rust".into(),
                path: "a.rs".into(),
            }),
            revision_id: "revision".into(),
            kind: "function".into(),
            name: None,
            lookup_key: None,
            ancestors: vec![],
            key: Key {
                kind: "function".into(),
                name: None,
                signature: None,
                ordinal: index,
            },
            range: range.clone(),
            name_range: None,
            header: Header {
                kind: "function".into(),
                name: None,
                modifiers: vec![],
                type_parameters: vec![],
                parameters: vec![],
                result_type: None,
                bases: vec![],
            },
            provenance_id: "proof".into(),
        }
    }

    /// Deterministic pseudo-random ranges, nested and overlapping, some empty.
    fn ranges(seed: u64, count: usize) -> Vec<Range> {
        let mut state = seed;
        let mut next = |bound: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) % bound) as usize
        };
        (0..count)
            .map(|_| {
                let start = next(64);
                Range {
                    start,
                    end: start + next(24),
                }
            })
            .collect()
    }

    #[test]
    fn range_and_containment_indexes_agree_with_a_scan() {
        for seed in 0..64 {
            let indexed = ranges(seed, (seed as usize) % 40);
            let gaps = RangeIndex::new(indexed.iter().map(|r| (r.start, r.end)));
            let declarations = ContainmentIndex::new(&indexed);
            for span in ranges(seed + 1000, 80) {
                let contains = |r: &Range| r.start <= span.start && span.end <= r.end;
                assert_eq!(gaps.contains(&span), indexed.iter().any(contains));
                let holding: Vec<&Range> = indexed.iter().filter(|r| contains(r)).collect();
                let only = match holding[..] {
                    [one] => Some(one.clone()),
                    _ => None,
                };
                assert_eq!(gaps.only_containing(&span), only);
                assert_eq!(
                    gaps.intersects(&span),
                    indexed.iter().any(|r| intersects(r, &span))
                );
                let mut found = Vec::new();
                declarations
                    .for_each_containing(&span, &mut || Ok(()), |index| found.push(index))
                    .unwrap();
                found.sort_unstable();
                let expected: Vec<usize> = (0..indexed.len())
                    .filter(|&index| contains(&indexed[index]))
                    .collect();
                assert_eq!(found, expected, "seed {seed}, span {span:?}");
            }
        }
    }

    /// #1690: finding the one gap that holds each of many sibling macros is a binary search
    /// each, also when a gap around all of them holds every one twice.
    #[test]
    fn the_only_gap_of_each_of_many_siblings_is_a_binary_search() {
        const SIBLINGS: usize = 10_000;
        let sibling = |at: usize| Range {
            start: 10 * at + 1,
            end: 10 * at + 9,
        };
        for around in [false, true] {
            let all = around.then_some((0, 10 * SIBLINGS));
            let gaps = RangeIndex::new(
                (0..SIBLINGS)
                    .map(|at| (10 * at + 1, 10 * at + 9))
                    .chain(all),
            );
            COMPLEXITY_WORK.with(|work| *work.borrow_mut() = ComplexityWork::default());
            for at in 0..SIBLINGS {
                let only = (!around).then(|| sibling(at));
                assert_eq!(gaps.only_containing(&sibling(at)), only);
            }
            let compared = COMPLEXITY_WORK.with(|work| work.borrow().native_gap_query_records);
            assert!(compared <= SIBLINGS * 2 * 16, "{compared} comparisons");
        }
    }

    /// #1721 review: a blocker index is charged its retained capacity before it allocates,
    /// and every inspected row is charged, kept or not. Charging one row's bytes per push
    /// let a growing Vec keep up to about twice what was charged (40,968 B for 24,600 B at
    /// 1,025 blockers).
    #[test]
    fn blocker_index_reserves_its_retained_capacity_before_allocating() {
        for count in [0, 1, 2, 3, 17, 1025] {
            let rows = ranges(count as u64, count);
            let blocking = |index: usize| index % 3 != 1;
            let rows_of = || {
                rows.iter()
                    .enumerate()
                    .map(|(index, row)| blocking(index).then_some(row))
            };
            let mut inspected = 0;
            let mut reserved = 0;
            let index = RangeIndex::charged(
                rows_of,
                || {
                    inspected += 1;
                    Ok(())
                },
                |bytes| {
                    reserved += bytes;
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(
                inspected,
                2 * count,
                "every row is charged in both passes, kept or not"
            );
            assert_eq!(index.len(), (0..count).filter(|i| blocking(*i)).count());
            assert!(
                reserved >= index.heap_bytes(),
                "{count} rows: reserved {reserved} B, retained {} B",
                index.heap_bytes()
            );
            let mut refused_inspections = 0;
            let refused = RangeIndex::charged(
                rows_of,
                || {
                    refused_inspections += 1;
                    Ok(())
                },
                |_| anyhow::bail!("live budget exhausted"),
            );
            assert!(refused.is_err());
            assert_eq!(refused_inspections, count);
        }
    }

    /// #1721 review (trellisbot): cancellation that arrives after the count pass stops the
    /// fill pass within one row; it does not scan every row and build the index anyway.
    #[test]
    fn blocker_index_fill_pass_stops_on_cancellation() {
        let rows = ranges(7, 64);
        let cancelled = std::cell::Cell::new(false);
        let filled = std::cell::Cell::new(0);
        let result = RangeIndex::charged(
            || {
                rows.iter().map(|row| {
                    if cancelled.get() {
                        filled.set(filled.get() + 1);
                    }
                    Some(row)
                })
            },
            || {
                if cancelled.get() {
                    anyhow::bail!("cancelled");
                }
                Ok(())
            },
            |_| {
                // The count pass is over: cancellation arrives before the fill pass.
                cancelled.set(true);
                Ok(())
            },
        );
        assert!(
            result.is_err(),
            "a cancelled fill pass must not build the index"
        );
        assert!(
            filled.get() <= 1,
            "the fill pass inspected {} rows",
            filled.get()
        );
    }

    /// #1721 review: the owner query matches the declaration scan, allocates only the owner
    /// ID, and reserves that ID through the caller before cloning it.
    #[test]
    fn owner_query_agrees_with_the_scan_and_reserves_only_the_owner_id() {
        for seed in 0..64 {
            let declarations: Vec<Declaration> = ranges(seed, (seed as usize) % 40)
                .iter()
                .enumerate()
                .map(|(index, range)| declaration(index, range))
                .collect();
            let index = ContainmentIndex::new(declarations.iter().map(|d| &d.range));
            for span in ranges(seed + 1000, 80) {
                let containing: Vec<&Declaration> = declarations
                    .iter()
                    .filter(|d| d.range.start <= span.start && span.end <= d.range.end)
                    .collect();
                let expected = innermost(&containing).map(|d| d.syntax_id.clone());
                let mut reserved = Vec::new();
                let owner = index
                    .owner(
                        &declarations,
                        &span,
                        || Ok(()),
                        |bytes| {
                            reserved.push(bytes);
                            Ok(())
                        },
                    )
                    .unwrap();
                assert_eq!(owner, expected, "seed {seed}, span {span:?}");
                assert_eq!(
                    reserved,
                    owner.iter().map(|id| id.len() as u64).collect::<Vec<_>>(),
                );
                if owner.is_some() {
                    let refused = index.owner(
                        &declarations,
                        &span,
                        || Ok(()),
                        |_| anyhow::bail!("live budget exhausted"),
                    );
                    assert!(refused.is_err(), "an unadmitted owner ID is not cloned");
                }
            }
        }
    }
}
