# Amendment (#1637): language rows count call sites, not only documents

- **Issue:** [#1637](https://github.com/SquashMerge/trellis/issues/1637)
- **Owner ruling:** the owner approved building [#1637](https://github.com/SquashMerge/trellis/issues/1637) on 2026-12-10: add a per-language site-level summary to `scopeCoverage` and its CLI equivalent (bound sites, sites without evidence, unresolved sites and opaque-construct skips by gap kind), from the published index with no extra pass over sources at read time, keep the per-document states, and say what `partial` means
- **Date:** 2026-12-10
- **Ratification:** Ratified by the supervisor on 2026-12-11 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-10 approval of #1637. Text cleared by Prime2 at 728197e3 (PR #1644)
- **Amends:** [Amendment (#528): imported evidence and agent-sized responses](../../mcp-readonly-pilot-contract.md#amendment-528-imported-evidence-and-agent-sized-responses), [Import trust and freshness](../../daemon-v1.md#import-trust-and-freshness)

A Rust document's semantic tuple is `partial` when even one producer occurrence in it could
not be anchored to native syntax, usually one inside a skipped macro invocation or attribute.
On this repository that made 640 of 738 Rust documents `partial` while almost every call in
them was bound, and every `scopeCoverage` row read "partial". Benchmark agents took that as
weak evidence and re-checked Trellis answers with grep. Each language row now also counts
the language's call sites. `toolVersion` is **57** (previously 56, #1645). This section adds to the #528 language-status bullet and the #930
rows bullet; everything else in them stands.

## What `partial` means

A semantic tuple is `partial` when the import published the document's producer facts but
could not attach every one of them to the document's native syntax. The
[coverage reasons](../../semantic-evidence/contract-v1.md#coverage-reasons-520) name why: an
occurrence inside a construct the native index skips (`macroInvocation`, `attributeItem`,
`macroDefinition`, `other`), a per-document cap, an omitted dependent, or a diagnostic of the
captured join. It describes the document's facts as a whole. It does not say that the
document's calls are unbound, or that the facts Trellis did publish for it are weaker than a
`complete` document's: each published binding carries its own proof and freshness. The
per-document states, their counts, `partial:true` on the envelope and the
`coverageIncomplete` warning are unchanged; `sites` below says how many calls are bound.

*Amended by [#1674: completeness per answer, not per document](1674-answer-completeness.md).*

*Amended by [#1684: a recovered producer reference no longer contributes to partiality as an opaque skip](1684-producer-references-in-native-gaps.md#shared-status-and-catalog).*

## The site summary

Every `LanguageStatus.semantic` (describe `languages`, find and search `scopeCoverage`, and
the other tools' scope rows and lookup alternatives) requires the closed

```
sites:{bound:UInt,unresolved:UInt,noEvidence:UInt,
       opaqueSkips:{macroInvocation:UInt,attributeItem:UInt,macroDefinition:UInt,other:UInt}}
```

Like the row's semantic `coverage`, it covers the language at the admitted head, not only the
searched scope or the answer's items.

- **Population.** The language's measured calls: the native call sites of its documents at
  the admitted head, the population `trellis status` counts as `calls`. `bound`, `unresolved`
  and `noEvidence` partition them, so they sum to that count.
- **Selection.** A call's selected bindings are the rows the language's selected producer
  (#483) publishes for it in a selected `complete` or `partial` tuple at the head, or, for a
  document read from an older basis (#620 `olderBasis`), in that basis's tuple, as call items
  read them. A pending document (`catchingUp`, `needsReimport`) selects none.
- **`bound`:** calls with a selected binding to a target: `resolved`, `external` or
  `ambiguous`. A call with several rows counts once, and is bound when any of them names a
  target, as the reader prefers such a row.
- **`unresolved`:** calls whose selected rows are all `unresolved`: the producer saw the call
  and named no target.
- **`noEvidence`:** every other call: its document has no selected `complete` or `partial`
  tuple (failed, unselected, pending, or no producer), or the producer published no fact that
  joins it. A language without a producer has all its calls here.
- **`opaqueSkips`:** the recorded unsupported occurrences, by gap kind, of the selected
  `partial` tuples under the selection rule above: the head's, and the basis tuple of each
  `olderBasis` document (zero when no selected tuple is partial). They are producer occurrences inside skipped
  constructs, not measured calls, so they are not part of the partition. An occurrence there,
  a call included, has no native site to anchor to, so it shows here and not under
  `noEvidence`.
  *Amended by [#1684: count only unrecovered opaque skips](1684-producer-references-in-native-gaps.md#shared-status-and-catalog).*
- **Describe's partial reasons.** `sites.opaqueSkips` replaces describe's
  `partialReasons.unsupportedOccurrences`, which this amendment removes from describe: it
  would repeat the same counts in the same row. The other `partialReasons` counts and its
  `summary` are unchanged, and the import report and `trellis status` keep their
  `unsupportedOccurrences`. Trellis is pre-release, so nothing keeps the old shape.
- **Freshness.** The counts do not split by freshness: the row's `freshness` is the worst of
  its usable tuples, and during catch-up an `olderBasis` document's bound calls are
  `possiblyStale`, as its call items are.
- **Stored at publication.** The counts are not aggregated over calls or bindings at read
  time: on this repository that took about 0.1 s for the native calls and 0.9 s for the
  bindings, on every answer. Native publication stores each document version's measured
  call count on the version, and semantic publication stores each payload's `bound` and
  `unresolved` call counts on the payload, from the bindings it writes, with the rule above.
  Both are immutable with the row they sit on, and a payload shared by later revisions
  (Decision 0021) carries its counts with it. A read sums them over the head's documents and
  selected tuples, one row per document, plus a point lookup on the full tuple key for each
  `olderBasis` document during catch-up, in the same admitted read as the rest of the row,
  with no pass over sources. The index schema is **53** (previously 52), so an older index is
  rebuilt, never migrated.
- **Checked on read.** Stored counts are trusted as published (#261), but the read checks the
  sums it already has: if `bound + unresolved` exceeds the measured calls, or a total of
  stored counts (including the partial tuples' skips) exceeds 2^53-1, or any count the row
  would carry does after the head and `olderBasis` selections are combined, the counts cannot
  partition the calls or fit a `UInt`. The totals are taken so that an overflow is this typed failure, not a
  plain SQL error. That is selected-index corruption: the
  answer fails with the typed `store_unavailable` failure and a rebuild is scheduled, never
  a success with numbers that do not partition. Every MCP evidence read reaches that
  failure inside its reported read: the pin it takes first is the head status, without the
  per-language semantic projection.
- **Bounds.** The 65,536-byte response cap and every page and frame-fit rule are unchanged;
  the field takes part in the fit like any other.

## The CLI

Each `trellis status` (and `GET /api/status`) `semanticLanguages` row adds the same `sites`
object, from the same counts. Its `calls` is now read from the same stored per-version
counts, so it is the total `sites` partitions; its meaning is unchanged. `internal`,
`external`, `ambiguous` and `unresolved` are unchanged and are still counted from the
binding rows at read time, so `trellis status` keeps that per-binding read; the MCP rows do
not make it. Their `unresolved` (the calls not resolved, external or ambiguous) is
`sites.unresolved + sites.noEvidence`.

*Amended by [#1684: CLI and HTTP status share the revised settlement counts](1684-producer-references-in-native-gaps.md#shared-status-and-catalog).*

## Catalog

The seven full output schemas with a `LanguageStatus` add the required `sites` to its
`semantic` object, describe's drops `partialReasons.unsupportedOccurrences`, and describe's
description says what `semantic.sites` counts and that a `partial` document is often fully
bound outside skipped macro spans. The default advertised envelopes change only in that
description, since they do not describe nested rows.

## Measurements

A fresh index of this repository at the implementing commit under a private `HOME`, with
rust-analyzer and scip-typescript imported:

| Language | Measured calls | `bound` | `unresolved` | `noEvidence` | `opaqueSkips` | Documents complete / partial / failed |
| --- | ---: | ---: | ---: | ---: | --- | --- |
| Rust | 311,934 | 299,936 (96.2%) | 7,542 | 4,456 | macroInvocation 36,769, attributeItem 13,733, macroDefinition 12 | 45 / 667 / 57 |
| JavaScript | 86,437 | 20,672 | 21,514 | 44,251 | none | 275 / 1 / 0 |

Response lines, with the parent commit's answer to the same request first (`index_workspace`):

| Call | Before | After | Change |
| --- | ---: | ---: | ---: |
| `trellis_find_symbols` | 6,055 | 6,209 | +154 (one scope row) |
| `trellis_find_symbols` compact | 2,398 | 2,552 | +154 |
| `trellis_incoming_calls` (default 6 callers) | 26,861 | 27,571 | +710 (five scope rows) |
| `trellis_incoming_calls` compact | 7,004 | 7,158 | +154 (one row) |
| `trellis_workspace_describe` | 4,394 | 4,905 | +511 (`sites`, less describe's `unsupportedOccurrences`) |

Catalog, the legacy `tools/list` line with the largest admitted request ID: the default
catalog goes from 45,720 to 45,881 bytes (+161, the description), under the 65,536-byte
frame budget, and describe's entry from 3,107 to 3,268 bytes, under 4,096. The opt-in full
catalog (`--tools all --full-output-schemas`) goes from 257,968 to 261,638 bytes (+3,670),
506 bytes under the 262,144-byte `CATALOG_BYTES` cap.
