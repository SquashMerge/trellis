# Amendment (#1744): scoped Explore callable metrics

- **Issue:** [#1744](https://github.com/SquashMerge/trellis/issues/1744), [#1775](https://github.com/SquashMerge/trellis/issues/1775)
- **Owner ruling:** The owner-approved [Explore-first design §2.2](../../design/1744-explore-first-surface.md#22-the-metrics-aspect), [applicability](../../design/1744-explore-first-surface.md#25-applicability-after-this-design) and [labels](../../design/1744-explore-first-surface.md#26-completeness-and-labels-per-new-answer) add measured callable rankings to Explore, with the approved one-app and cross-source-set directory populations.
- **Date:** 2026-12-18
- **Ratification:** Ratified by the supervisor on 2026-12-22 under the owner's amendment-ratification delegation (2026-11-08).
- **Amends:** [#1584 input](1584-explore.md#session-selection-and-input), [#1584 applicability](1584-explore.md#applicability-and-defaults), [#1584 rows](1584-explore.md#closed-output-and-rows), [#1584 metadata](1584-explore.md#exact-metadata-and-closure), [#1584 source scope](1584-explore.md#source-scope), [#1584 admission and fit](1584-explore.md#admission-hints-and-fit), [#989 population](989-ranked-callable-metrics.md#query-and-population), [#989 lifecycle](989-ranked-callable-metrics.md#result-and-lifecycle), [metrics population](../../metrics.md#aggregation-and-unavailability), [metrics read reuse](../../metrics.md#rows-shared-with-architecture-556)

`toolVersion` is **80** (previously 79, #1840), assigned once for the #1775
batch. `schemaVersion` remains 1 and `metricsVersion` remains
`metrics:v1`. This amendment adds no tool, profile, scoring rule, persistent
state or classic selector. The pre-flip catalog memberships and all existing
kind defaults remain unchanged. It does not activate amendment 7's budgets.

## Input and population

Append `metrics` to the aspect order. Optional
`metric:"cognitive"|"cyclomatic"|"loc"|"parameters"` defaults to `cognitive`.
A supplied metric requires explicitly supplied `aspects` containing `metrics`;
otherwise the call fails `invalid_request`. There is no `min`, `role` or
`sourceSetId` input on Explore.

The population is #989's existing measured callables, selected by complete
`DocumentKey` before measurement, partial-file collection and ranking:

| Target | Member documents M |
|---|---|
| workspace | Every native document |
| directory | Every document recursively below the literal directory, across source sets (N4) |
| app | The one resolved app's member documents (N1) |
| file | The resolved file document |
| layer | The resolved layer's member documents |

Intersect M with S, the existing `paths` source selection. An empty
intersection yields an applicable empty section. `paths` never changes target
resolution. Symbol, endpoint and rule targets omit explicitly requested metrics
as `not_applicable`; unrequested metrics is `not_requested` for every kind.
App and layer membership comes from the published assignment matching the
admitted code basis and the attempt's one captured rules configuration.

## Rows, metadata and labels

Rows are tagged `metric`. Compact rows are exactly
`{name,kind,role,lookupKey,path,lines,cognitive,cyclomatic,loc,parameters}`.
`lookupKey` is the complete stable lookup key, otherwise the SID, accepted as
a symbol target. Inherited nullable names and line spans retain their meaning.

Full rows retain #989's
`{sourceSetId,language,path,sid,range,name,kind,role,value}` and add the other
three scores by metric name. `value` is the selected metric. Native ranges,
roles, measured zeros and score meanings are unchanged. Order is selected
value descending, then ascending source set, language, path, range start,
range end and SID, exactly #989's ranker.

The metrics section adds
`meta.metrics={metricsVersion:"metrics:v1",metric,eligibleCount,partialFileCount}`.
Full detail additionally includes `meta.metrics.partialFiles`. Both counts
and the full list describe the whole M∩S, independent of page and byte cut,
including partial documents that have no callable rows. Other metadata
families retain their existing meaning. There is no completeness claim:
the section is always structurally `partial:true`, with `syntaxOnly`, even
when empty.

*Amended by [#1852: compact answers give `observedOnly` too, and leave out a zero `partialFileCount`](1852-short-compact-answers.md#warnings-are-codes).*

## Paging, admission and failures

Limit defaults to 20, range 1–50. The metrics section uses the inherited
24,576-byte page target and Explore's complete compact/full frame bounds.
Rows fit as an ordered prefix, without skipping an oversized row or returning
a nonadvancing one-section continuation. Required fixed metadata and
whole-scope partial files are never clipped; an unfit required frame fails
atomically. Existing typed size errors and `over_budget` disclosures remain.

Offset above zero requires `expectedBasis`, otherwise `invalid_request`.
Offset equal to total succeeds with an empty terminal page; past total is
`range_too_large`. Explore still checks the expected admitted head before
resolution and has no historical fallback.

**The basis pins code, not rules.** After any rules edit, callers scanning
app or layer metrics discard accumulated pages and restart at offset zero.
The server does not detect such an edit between calls or reject a continuation
solely because the rules changed.

One admitted response, one captured configuration and one finish fence govern
the entire attempt. Metrics reuses published measured rows when available,
or the existing bounded metrics traversal, without requesting another
architecture core or adding scoring work to core publication. Classic ranked
reads retain their selectors, selected `value`, validation and prepared-row
policy. App/layer reads preserve `building` and located `invalid_rules`;
common deadline, cancellation, revision, corruption and bounds failures stay
typed and atomic. A failed attempted section fails the whole call.
