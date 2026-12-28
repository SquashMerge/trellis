# Amendment (#1684): report producer references separately from calls

- **Issue:** [#1684](https://github.com/SquashMerge/trellis/issues/1684)
- **Owner ruling:** Report [#1684](https://github.com/SquashMerge/trellis/issues/1684) phase 1 evidence as ordinary references, not as gaps or calls. The [implementation approval](../contract-v1/1684-producer-references-in-native-gaps.md#implementation-approval-and-limits) accepts bounded standalone samples without reference continuation, with paging in Explore.
- **Date:** 2026-12-13
- **Ratification:** Ratified by the supervisor on 2026-12-16 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1684 rulings (2026-12-13) and the gate-2 conditions (bounded reference samples with explicit omissions in standalone tools, paging in phase 2 #1690; no public gap naming), as confirmed in Prime's source review of #1721.
- **Amends:** [Outgoing calls](../../mcp-readonly-pilot-contract.md#trellis_outgoing_calls-w4), [Incoming calls](../../mcp-readonly-pilot-contract.md#incoming-calls-syntax-tier), [Call graph and response fit](../../mcp-readonly-pilot-contract.md#trellis_call_graph-40), [#1598 graph response](1598-call-graph-callers.md#amendment-1598-bounded-caller-traversal), [Architecture references](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129), [References DTO](../../rules.md#references-data), [Semantic site bindings](../../rules.md#semantic-bindings-523), [#1584 rows](1584-explore.md#closed-output-and-rows), [#1584 proof closure](1584-explore.md#exact-metadata-and-closure), [#1584 paging and fit](1584-explore.md#admission-hints-and-fit), [#1640 compact rows and metadata](1640-explore-compact-sections.md#default-compact-rows-and-metadata), [#1672 full-detail compatibility](1672-slim-compact-rows.md#amendment-1672-slim-compact-explore-and-call-graph-rows), [#1672 compact rows](1672-slim-compact-rows.md#compact-rows), [#1672 compact metadata](1672-slim-compact-rows.md#compact-metadata), [#1637 partial state](1637-site-coverage.md#what-partial-means), [#1637 site summary](1637-site-coverage.md#the-site-summary), [#1637 CLI and HTTP status](1637-site-coverage.md#the-cli), [Daemon import status](../../daemon-v1.md#import-trust-and-freshness), [#1674 unmeasured source](1674-answer-completeness.md#unmeasured-source), [#1674 probes](1674-answer-completeness.md#probes), [#1674 summary](1674-answer-completeness.md#the-summary)

## Directional lists and graphs

Resolved standalone incoming and outgoing call lists and both MCP call graph
directions add required `data.references:{total:UInt,omitted:UInt,items,provenance}`
and `data.referenceCoverage:{gapDocuments:UInt}` in compact and full detail.
Incoming selects by target; outgoing selects by proved owner. Apply existing basis,
historical selection, scope, app/test, range and direction filters before deduplicating
and counting. Each item identifies its source version and span, canonical target,
optional owner and a proof ID resolving to one emitted proof. The capture's
authenticated `generation.origin` is projected as `origin` (`trellisRun` or
`ownerPickup`) when known, omitted otherwise; it does not identify expansion origin.
The reference provenance table closes over emitted references independently of any
native proof table.

*Amended by [#1855: outgoing also selects by the closures a declaration contains](1855-graph-through-closures.md#call-lists-and-explore).*

Reserve the encoded mandatory sidecar fields, empty arrays, and worst-case digits
for the three wire-safe counters before fitting native rows. This qualifies the
earlier fit rule: the reservation can move the native byte cut, but the native
fit algorithm and byte cap do not change. Do not re-fit native rows based on the
actual counter widths. Use only the remaining bytes for the longest directional
prefix of reference rows and their proof closure, with span and target as tie-breakers.
Report `omitted = total − items.length` even for an empty sample with a nonzero
total. Reference rows themselves never displace more native rows.

For graphs these fields sit beside `data.result`. Count and order by the expanded
subjects still present after final native fit, then by directional order. Each row
identifies its retained subject. No new native nodes, edges, traversal, frontiers or
call counts follow from a reference, and core and browser graph results are unchanged.
Existing native call classifications, labels and text summaries still describe calls.

**Known phase 1 limit:** the standalone relations are bounded samples. Neither a
reference cursor nor reuse of a native continuation fetches omitted references.
Explore provides continuation for its declaration callers/callees instead.
[#1700](1700-call-list-paging.md)'s `offset` pages the native calls of the standalone
lists only: every page carries the same bounded reference sample and coverage.
*Amended by [#1690: references page with the native calls in one stream, and a graph hands its subjects off to it](1690-producer-calls-and-paging.md#one-stream-per-relation): this limit no longer holds.*

## Explore and architecture display

Append a separately typed `references` group after native declaration callers/callees;
keep sections that have only references. One section `offset`/`limit` slices that flat
stream; `total` counts native and reference rows before page and byte fit. Fit an ordered
prefix with the emitted rows' proof closure. `nextOffset` is `offset + emitted` when
more rows remain, and null at the end; equal total is empty terminal and past total
keeps the existing `range_too_large` refusal. Use bounded-response failure when a
required row and proof cannot fit even alone, not a zero-progress success.
`meta.referenceCoverage` and the emitted proof table `meta.referenceProvenance` stay
in both detail modes. This proof table is not the native provenance removed by compact
projection. Native labels still describe the native subset and native scope; a
reference-only continuation does not signal call truncation.
*Amended by [#1744: it does, as in the call tools](1744-explore-parity.md#callers-and-callees).*
*Amended by [#1690: reference rows follow the segment order, and a section reads only its page's rows](1690-producer-calls-and-paging.md#explore).*

*Amended by [#1852: compact Explore keeps `referenceCoverage` only when it counts a gap, and proofs in full detail only](1852-short-compact-answers.md#metadata).*

The MCP and CLI architecture reference views, Explore inbound/outbound references and
observed users opt into the same display-only merge after structural site matching.
A structural overlap, unresolved native site or same-span different target cannot
consume the reference. Suppress only an equivalent resolved native reference of the
same version, span and target. Keep ordinary internal classification with provenance
and known origin, exact production/test memberships, and existing basis, historical
selection, group paging and site samples; count before sampling. Apply eligible-owner
and handler-range filters before counting. Endpoint callers remain HTTP-evidence-only.
Shared rule evaluation, check/explain/diff, rule prompts, browser architecture, call
predicates, external/unresolved buckets and architecture-global partiality are unchanged.

## Reference coverage

`referenceCoverage.gapDocuments` counts documents **still uncovered** for the
scoped reference relation, not documents with recovered producer evidence. This is a
separate count from #1674's native call `completeness.gapDocuments`. It does not certify
calls or declarations or change the existing labels and warnings for calls and Find.

Credit requires the current selected producer and basis's authenticated `Covered`
input and complete applicable reference-use settlement. The admitted, requested
producer scope must handle ordinary non-definition occurrences. Neither an output
`complete` tuple nor observed roles prove that; a proved region may have zero
occurrences, and a document partial solely because of a located skip may prove a
different region. A located skip blocks intersected regions. Unlocated applicable
skips, document-wide reference blockers, unsupported applicable or partial/missing
producer input, caps, exclusions and stale or pending basis block document credit.
Inherited input needs authenticated selected-base and destination proof.
*Amended by [#1793: a Rust native gap earns no reference credit until a versioned driver and reader prove in-region use accounting](1793-no-rust-gap-reference-credit.md).*

Grouped and single-version reads use the same actual `reference` inventory, not
`callee`, and subtract only matching proof. For gaps that remain, apply #1674's
name test for incoming references and owner/range overlap for outgoing references,
without the call-specific `(` test. Keep the unread or whole-document fallback and
refuse credit when the inventory cannot be proved. A graph counts the union of
uncovered documents for its retained expanded subjects.
*Amended by [#1738: the name test for references keeps format placeholders and skips other literal text and comments](1738-probes-skip-literals.md).*
*Amended by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*

## Shared status and catalog

The #1637 opaque counters report unrecovered skips, not all occurrences inside
opaque regions. Recovered references leave `sites.opaqueSkips` and the import and
status `unsupportedOccurrences`; crossing skips stay unmatched, and missing or
non-unique targets in a proved gap stay opaque skips. Staging, rejoin and delta
settlement feed the same published tallies to describe, scope rows, CLI and HTTP
status. Keep independent reasons and caps, the measured call partitions and request
reason codes. This qualifies #1637's explanation of semantic `partial`; it does not
replace the native call and Find summary or create a second read-time tally.

The closed compact and full output contracts add the reference fields and proof
closure. Describe `gapDocuments` as documents still uncovered in the catalog.
The envelope version, existing input shapes and byte bounds stay unchanged.
Explore's full output schema types reference rows, `referenceCoverage` and
`referenceProvenance` with the standalone tools' `ReferenceItem`, `ReferenceCoverage`
and `ReferenceProof`. The resolved target's kind decides which call sections carry them:
a declaration's callers and callees (an endpoint handler's callees included) always
do, even on an empty or terminal page, and an endpoint's HTTP callers never do.

`toolVersion` is 69 (`main` + 1 when this was written; the seed planned 66 → 67, which
other changes took). Whichever of the in-flight catalog changes merges later takes the
next free version and re-blesses the catalog fixtures. The schema version binds
separately at merge.
*Amended by [#1690: the call tools add `segment` and the graph `producerHandoff`](1690-producer-calls-and-paging.md#catalog).*
