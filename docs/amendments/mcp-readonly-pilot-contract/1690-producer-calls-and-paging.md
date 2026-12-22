# Amendment (#1690): page producer references with the native calls

- **Issue:** [#1690](https://github.com/SquashMerge/trellis/issues/1690)
- **Owner ruling:** Phase 2 adds a continuation for producer references in the standalone call tools and the call graph (owner, 2026-12-14, [comment on #1690](https://github.com/SquashMerge/trellis/issues/1690)). The owner accepted the [#1690 design](https://github.com/SquashMerge/trellis/pull/1728)'s recommendations as Prime amended them (2026-12-16/17): the graph continues by a pinned per-subject handoff, not a graph offset (answer 3), and `offset` and `limit` count kept stream rows across all segments (answer 8). This is slice 1 of that design: D1–D5 for the native and producer reference segments.
- **Date:** 2026-12-17
- **Ratification:** Ratified by the supervisor on 2026-12-17 under the owner's amendment-ratification delegation (2026-11-08). It implements slice 1 (reference paging) of the owner-approved #1690 design (#1728; owner answers of 2026-12-17). Prime's source review cleared it at b13d7920 (issuecomment-7819971363).
- **Amends:** [#1684 directional lists and graphs](1684-producer-references-in-native-gaps.md#directional-lists-and-graphs), [#1684 Explore and architecture display](1684-producer-references-in-native-gaps.md#explore-and-architecture-display), [#1684 shared status and catalog](1684-producer-references-in-native-gaps.md#shared-status-and-catalog), [#1700 paging](1700-call-list-paging.md#paging), [#1700 completeness of a page](1700-call-list-paging.md#completeness-of-a-page), [#1674 the summary](1674-answer-completeness.md#the-summary)

This replaces #1684's "Known phase 1 limit". Producer calls, the second segment of the
design's stream, come in a later slice; until then the stream has two segments.

## One stream per relation

`trellis_incoming_calls`, `trellis_outgoing_calls` and Explore's declaration callers and
callees sections each page one ordered stream:

1. the native calls, in #1700's order;
2. the producer references.

*Amended by [#1690: producer calls are a segment between the two](1690-producer-call-rows.md#the-stream).*

**Reference order.** Within a subject's segment, references are ordered by source path,
language, start and end, then by target language, path and syntax ID. For callees the
subject is the owner, so the owner comes first. This replaces #1684's caller order, which
started with role and proximity: that order made every page sort the whole relation. A
graph's sample is ordered by retained subject, then by this order.

## Standalone call lists

These rules extend #1700's paging.

- **`offset` and `limit`** count kept stream rows across both segments. A page holds rows
  `offset .. offset+limit`: native calls first, then, once the native segment ends on the
  page or before it, producer references in `data.references.items`.
- **`segment`.** A new input, `segment?: "all" | "producer"`, defaults to `"all"`. With
  `"producer"` the stream is the producer segment alone, and `offset` counts references. The
  page reads only the declaration and its lines: no native call or caller is read, ranked,
  filtered or counted, and no searched document is probed. Its native fields are empty
  (no rows, zero `bindingMatches`, `scopeCoverage` and site counts), and `completeness` is
  `partial` with the clause "native calls are not listed with segment \"producer\"". Any
  other value fails `invalid_request`.
- **Ends** are measured against the whole stream. The offset just past its last row gives
  an empty last page; an offset past it fails `range_too_large`. `nextOffset` is null
  exactly on the last page, and `completeness.truncated` is true exactly when `nextOffset`
  is not null, also when only references remain. The native read no longer refuses an
  offset past the native calls: it counts them, and the reference segment continues there.
- **Totals.** `data.references.total` counts the whole segment, on every page;
  `omitted` counts its rows not on this page. The native segment still has no total.
- **Fit.** Native rows are fitted as before, under the reserved reference counters at
  worst-case digits. References then fill the remaining bytes of the response cap, in
  stream order, with their proof closure, `page` and `nextCall` charged. A page whose first
  row, native or reference, cannot fit alone fails `range_too_large`; it never returns a
  success that makes no progress. `truncationReason` is `response_bytes` when the bytes cut
  either segment and `limit` when `limit` did.
  *Amended by [#1690: producer calls are rows of the call list, with their own counters](1690-producer-call-rows.md#call-lists).*
- **Counts.** `boundSites`, `unprovenSites` and #1700's pinned last-page recount keep their
  native meaning. A pinned page past the native segment recounts the whole native relation.
- **Basis.** At a pinned basis, pages neither repeat nor skip rows. A page whose
  `expectedBasis` is no longer current fails `revision_conflict`; the client restarts at
  offset 0. No opaque token is minted.

## A bounded read path

Each page reads producer references in passes over the selected index.

1. **A bound.** A count served by the target index (callers) or the owner index (callees),
   with no sort, visits at most one row past the reference site bound (250,000). More
   matching rows fail `bounded_work`, never a timeout, before anything is sorted. Every
   pass seeks each reference's selected document by the reference's own payload path, so
   its work does not grow with the revision's documents.
2. **Keys.** A pass over only keys, endpoints and roles applies the scope, counts every
   subject's segment and picks the page's rows. It is sorted into the segment order; the
   bound limits what that sort sees. The reference table has no source path column, so no
   index serves the callers' path order.
3. **Rows.** Only the page's rows are decoded with their proofs, so memory is proportional
   to `limit`. A page inside the native segment decodes no reference row, but still
   counts the segment.

## Explore

A callers or callees section's `total` counts the native calls and the whole reference
segment; a page decodes only its own reference rows, in the order above. `nextOffset`, the
terminal and past-total rules and the round-robin fit are unchanged.

*Amended by [#1690: typed `producerCalls` rows come before the reference rows](1690-producer-call-rows.md#explore-and-the-graph).*

## Call graph: a pinned per-subject handoff

A graph has no offset of its own. As in #1684, it samples the producer references of its
retained expanded subjects, and then adds the required
`data.producerHandoff: {tool, arguments, broadened, subjects, restartFromNode}`:

- **`tool`** is `trellis_incoming_calls` for `direction:"callers"`, else
  `trellis_outgoing_calls`.
- **`arguments`** are the arguments every subject shares: `schemaVersion`,
  `segment:"producer"`, the answer's basis as `expectedBasis`, and the graph's
  `semanticProducerId` and `workspace` when given as strings. Only arguments the standalone
  tool admits are copied; the handoff is checked with the tool's own validator before it is
  emitted. The client adds `symbolId` and `offset`.
- **`broadened`** names each graph filter the standalone tool cannot express: `app` when
  given, and `includeTests` when the graph leaves tests out. Rows outside the graph's scope
  can then appear on the handoff's pages.
- **`subjects`** has one `{symbolId, offset, total}` entry for each retained subject the
  sample did not emit whole. `total` counts the subject's rows in the graph's scope.
  `offset` counts the rows the sample emitted for it when `broadened` is empty, so they are
  a prefix of that standalone stream; otherwise it is 0, and rows may repeat but are never
  skipped.
- **`restartFromNode`** is null, or the index in `data.result.nodes` of the first subject
  whose entry did not fit. Every returned node at or after it is handed off at offset 0; a
  node without producer rows answers an empty last page.

*Amended by [#1690: the sample and the handoff's counts include producer calls](1690-producer-call-rows.md#explore-and-the-graph).*

**Fit.** The header, with `restartFromNode` at worst-case digits, is reserved before the
native fit, beside #1684's counter reservation; it can move the native byte cut, never the
fit rule. Subject entries are fitted next, in subject order at worst-case digits, then the
sample fills the bytes left, so the sample never displaces an entry. Each entry's real
offset is written last, and entries whose subject the sample emitted whole are dropped.
Every retained subject is therefore reachable from any answer.

**Stability.** Each continuation is a standalone read of one subject at the pinned basis.
It does not depend on what a graph attempt expanded, retained or cut, so two attempts that a
deadline stops at different points hand off pages that skip nothing. The native result,
`callSiteCount`, the frontiers, and the core and browser graphs are unchanged.

## Catalog

- **Inputs.** `trellis_incoming_calls` and `trellis_outgoing_calls` add `segment`. The
  graph's inputs are unchanged.
- **Outputs.** `trellis_call_graph` adds the required `data.producerHandoff`. The call
  tools' descriptions say that they page the calls, then the producer references, and
  that the graph's `producerHandoff` pages the producer references. The call lists'
  failures add `bounded_work`.
  *Amended by [#1690: shorter sentences, and the handoff pages producer rows](1690-producer-call-rows.md#status-and-catalog).*
- **Discovery.** `segment` is advertised bare, an enum without a description or default,
  and the call tools' sentences are short, so code-mode discovery of the default catalog
  grows by 96 bytes, to 18,941, inside its unchanged pin; Explore's is unchanged.
- `toolVersion` is **71** (previously 70, #1688 by #1730), the batch value the supervisor
  assigned at merge. The catalog fixtures are re-blessed. The envelope, `RESPONSE_BYTES`,
  `REQUEST_BYTES` and `CATALOG_BYTES` are unchanged.
