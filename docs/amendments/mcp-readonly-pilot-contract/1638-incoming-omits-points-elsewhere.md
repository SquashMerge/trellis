# Amendment (#1638): incoming calls leave out `pointsElsewhere` callers by default

- **Issue:** [#1638](https://github.com/SquashMerge/trellis/issues/1638)
- **Owner ruling:** `trellis_incoming_calls` omits name-matched callers whose binding names a different declaration (`pointsElsewhere`) by default and keeps only their count; this revises the #994 ruling (option B, 2026-11-26: label every name-matched caller and remove none) ([#1638](https://github.com/SquashMerge/trellis/issues/1638), owner, 2026-12-10)
- **Date:** 2026-12-10
- **Ratification:** Ratified by the supervisor on 2026-12-11 under the owner's amendment-ratification delegation (2026-11-08); it records the owner's explicit 2026-12-10 ruling on #1638 (revising #994 option B). Text cleared by Prime at 9fd5dee3 (PR #1642)
- **Amends:** [Amendment (#994): incoming callers say what their binding says](../../mcp-readonly-pilot-contract.md#amendment-994-incoming-callers-say-what-their-binding-says)

`toolVersion` is **58** (previously 57, [#1637](1637-site-coverage.md)),
because the catalog changes.

This revises the [#994 amendment](../../mcp-readonly-pilot-contract.md#amendment-994-incoming-callers-say-what-their-binding-says)'s
option B, "It removes, adds and reorders no caller", for `pointsElsewhere` callers only.
In the 2026-12-10 hard benchmark (#1377), one lookup of the free function `path` returned
44 KB in 50 rows, 37 of them `pointsElsewhere`: correct, but noise that stayed in context.

- **Default.** A caller whose binding test (#994, in its order) gives `pointsElsewhere` is
  left out of `callers`. A caller proven bound elsewhere is still left out by #724 and
  counted in `boundElsewhereOmitted` as before; the two counts never count the same caller.
  `boundHere`, `pointsHere` and `noTarget` callers stay listed, labelled as before.
  *Amended by [#1982: an external name that may be the checkout's own](1982-external-may-be-ours.md).*
  *Amended by [#2005: calls between JavaScript and TypeScript, and `new` of a class](2005-callers-js-ts.md).*
- **Where it applies.** The exclusion runs in the #724 ranked scan, before `limit` and
  `has_more` are decided, and uses the same selected binding (the shared #466 reader) that
  labels a listed caller. So paging, `limit`, `truncated` and the 65,536-byte response fit
  apply to the filtered list: a page holds `limit` callers whenever that many remain, and a
  left-out caller never makes a page look truncated. The scan reads ranked rows one at a time
  after the deadline check and stops at the first kept caller beyond `limit`, as #724 says.
  When few name matches are kept, it reads every match's binding; the call's deadline
  bounds that work, and a scan that outlasts it fails `deadline_exceeded` (retryable).
  When no producer is selected for the searched language no caller has a binding, nothing is
  left out and the scan still reads at most `limit + 1` rows.
- **Counts.** Data adds `pointsElsewhereOmitted:UInt` when at least one caller is left out
  this way; it is absent otherwise, and that response is unchanged. It counts over the same
  ranked callers as `boundElsewhereOmitted`: all of them when the scan reached the end,
  otherwise those ranked before the first kept caller beyond `limit`. So it is exact when
  `truncated` is false and a lower bound otherwise.
  `bindingMatches` keeps its four counters. `boundHere`, `pointsHere` and `noTarget` always
  count listed callers. By default `pointsElsewhere` equals `pointsElsewhereOmitted` (or 0)
  and no listed caller is `pointsElsewhere`, so the other three sum to `callers.length`.
  With the opt-in, `pointsElsewhere` counts the listed `pointsElsewhere` callers, and all
  four sum to `callers.length`, as in #994.
- **Opt-in.** The input adds optional `includeElsewhere:boolean` (default false; a
  non-boolean is `invalid_request`). `includeElsewhere:true` restores the #994 listing
  exactly: every caller the #724 exclusion keeps is listed and labelled, and
  `pointsElsewhereOmitted` is absent.
- **Shared paths.**
  - `trellis_explore`'s symbol `callers` section reads the same scan and projection, so it
    applies the same default. `IncomingMeta` adds `pointsElsewhereOmitted?:UInt` beside
    `boundElsewhereOmitted`, with the same per-page virtual-scan rule
    ([#1584](1584-explore.md#exact-metadata-and-closure)): byte fitting never changes it.
    `bindingMatches.pointsElsewhere` is that page's `pointsElsewhereOmitted` (or 0). This
    changes #1584's rule that an empty calls page has four zero `bindingMatches` counters:
    an empty callers page, terminal or over budget, still counts the `pointsElsewhere`
    callers its virtual scan left out. Explore has no opt-in input.
    *Amended by [#1744: Explore leaves out only proven callers](1744-explore-parity.md#callers-and-callees).*
    *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#every-page-counts-the-whole-list).*
  - `trellis_call_graph` with `direction:"callers"` ([#1598](1598-call-graph-callers.md))
    does not share this path: it expands only `boundHere` callers, so it never listed a
    `pointsElsewhere` caller and is unchanged.
  - There is no CLI incoming-calls command (`trellis query` walks callees only), so no
    CLI output changes.
- **Catalog.** The `trellis_incoming_calls` input schema adds `includeElsewhere`, its full
  output schema adds the optional data property `pointsElsewhereOmitted`, and its
  description says what is left out and how to list it. Describe's `toolVersion` constant
  becomes 58. Explore's catalog entry is unchanged (its sections are open objects).
- **Unchanged.** The name admission rules, `match`, ranking, the #724 exclusion and
  `boundElsewhereOmitted`, each listed caller's `bindingMatch`, `compact`, warnings,
  `partial`, the summary text, every other tool, and every bound and MCP budget.
