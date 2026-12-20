# Amendment (#1790): a list's status rides on its first row

- **Issue:** [#1790](https://github.com/SquashMerge/trellis/issues/1790)
- **Owner ruling:** the owner filed [#1790](https://github.com/SquashMerge/trellis/issues/1790) on 2026-12-19, after that day's benchmark. It asks for completeness where code-mode projections keep it, in one place in Explore, without making Explore's per-call payload larger than it was before #1740. The removals below await the owner's ruling. See the [design note](../../design/1790-completeness-survives-projection.md#7-owner-questions)
- **Date:** 2026-12-19
- **Ratification:** proposed, for owner ratification. It removes public fields (#1740's `page.completeness`), changes the text of the #1674 and #1688 `note`, and adds a field to row DTOs
- **Amends:** [#1740 the mirror](1740-page-completeness.md#the-mirror), [#1740 references](1740-page-completeness.md#references), [#1674 the summary](1674-answer-completeness.md#the-summary), [#1688 the summary](1688-reference-completeness.md#the-summary), [#1584 closed output and rows](1584-explore.md#closed-output-and-rows)

`toolVersion` is **75**, the next free value after the provisional 73 (#1775) and 74 (#1788).
Main is at 72. The supervisor assigns the merge batch's value. Tool descriptions and the
default advertised envelopes are unchanged, so code-mode discovery is the same size. The
full output schemas change.

## Why

In the 2026-12-19 benchmark, code-mode agents kept #1740's `page.completeness` in 23 of 74
projected calls, references and Explore results. Of the 51 results that lost it:

- 11 kept the row array but not `page`;
- 40 picked named row fields or aggregated them, which no placement survives.

Agents peek at the head of a row array (`rows[0]`, `slice(0, k)`) far more often than at its
tail. The [design note](../../design/1790-completeness-survives-projection.md) has the
counts.

## The marker

A list with a completeness summary carries one compact marker on its first row:

```
list:{status:"complete"|"partial", nextOffset:UInt|null, gapDocuments:UInt}
```

- **Values.** `status` and `gapDocuments` are the same fields of the list's summary, on every
  page, in both detail modes and whatever `compact` is. `nextOffset` is the page's
  `nextOffset`: it is not null exactly when rows of this list lie past the page. The marker
  adds no evidence and never disagrees with its sources.
- **Where:**
  - `trellis_incoming_calls`: `data.callers[0]`. `trellis_outgoing_calls`: `data.calls[0]`.
    Both also mark `data.references.items[0]` when the page lists producer reference rows
    (#1690). Each marker carries the answer's summary (`data.completeness`).
  - `trellis_references`: the first row of each non-empty paged array of the page (`modules`,
    `production`, `tests`, `unresolved`, `externalPackages`, or `groups` when grouped), from
    `data.completeness`.
  - Explore `callers` and `callees` sections whose `meta.native.incoming` or `outgoing` carries
    `completeness`: `rows[0].row.list`, inside the first tagged row's `row` whatever its type,
    including an appended reference row.
  - Explore `references` sections: the first row of each `view` on the page, from
    `meta.references.out.completeness` or `meta.references.in.completeness`.
  - Observed users: the first `observed_user` row of a page, from
    `meta.references.users.completeness`.
- **Nowhere else.** No other row carries `list`. An empty row array carries none.
  Compact `meta.defaults` (#1672) never holds it. These carry none:
  - call graphs;
  - an endpoint's structural callers;
  - every other section and tool.
- **Size.** About 64 bytes of JSON per marker. It does not grow with the rows.

## Page

`page` is a cursor again. Remove `completeness` from these pages:

- `trellis_incoming_calls` and `trellis_outgoing_calls` (`data.page`);
- `trellis_references` (`data.page`);
- Explore's native `callers` and `callees` sections (`sections[].page`).

This supersedes the [mirror](1740-page-completeness.md#the-mirror) and the
[references](1740-page-completeness.md#references) section of #1740. The page shapes are
again #1700's `{offset, nextOffset, nextCall?}`, the architecture page
`{offset, nextOffset, total}`, and #1584's `Page`.

## Notes

The `note` of the #1674 and #1688 summaries no longer ends with the fixed sentence that
names the limits:

- "Not seen by a name match: …" for callers;
- "Not seen: …" for callees;
- "Structural conventions are not compiler resolution; see limitations." for references.

`limits` is unchanged and still names them as codes. This holds in every tool and both
detail modes.

## Unchanged

- Every other summary field, and where each summary sits.
- Labels and warnings, including `coverageIncomplete`.
- `referenceCoverage` (#1684), which describes a different relation.
- Paging order and semantics, the call graph, bounds, tool descriptions and the advertised
  envelopes.

## Catalog

The full output schemas change:

- They add a closed `ListStatus` definition.
- They add an optional `list` property, referring to `ListStatus`, on:
  - `IncomingCaller`, `CompactIncomingCaller`, `CallItem` and `CompactCallItem`;
  - `ReferenceItem`;
  - the paged row definitions of `trellis_references`.
- They remove `completeness` from the call lists' and `trellis_references`' `data.page`.

Explore's full schema gains `ListStatus` through `ReferenceItem`. Its other rows are open
objects. The full Explore entry stays within 12,288 bytes (#1684), and the full catalog stays
within #1725's headroom.
