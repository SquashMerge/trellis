# Amendment (#1790): a list's status rides on its first row

- **Issue:** [#1790](https://github.com/SquashMerge/trellis/issues/1790)
- **Owner ruling:** the owner filed [#1790](https://github.com/SquashMerge/trellis/issues/1790) on 2026-12-19, after that day's benchmark. It asks for completeness where code-mode projections keep it, in one place in Explore, without making Explore's per-call payload larger than it was before #1740. On 2026-12-20 the supervisor, who wrote that acceptance line, clarified that it compares a fixed retained payload (see [Payload](#payload)). See the [design note](../../design/1790-completeness-survives-projection.md#7-owner-questions)
- **Date:** 2026-12-19
- **Ratification:** Ratified by the owner on 2026-12-20. The owner chose A′ as specified in the design note at c0c44fe9, with both removals: #1740's public `page.completeness`, and the fixed limits sentence in every completeness note, the call graph's included. The design was approved on [PR #1796](https://github.com/SquashMerge/trellis/pull/1796)
- **Amends:** [#1740 the mirror](1740-page-completeness.md#the-mirror), [#1740 references](1740-page-completeness.md#references), [#1674 the summary](1674-answer-completeness.md#the-summary), [#1688 the summary](1688-reference-completeness.md#the-summary), [#1584 closed output and rows](1584-explore.md#closed-output-and-rows)

`toolVersion` is **74** (previously 72), provisional. #1788 did not bump it, and the
supervisor assigns the final value at merge. Tool descriptions and the
default advertised envelopes are unchanged, so code-mode discovery is the same size. The
full output schemas change.

## Why

In the 2026-12-19 benchmark, code-mode agents kept #1740's `page.completeness` in 23 of 74
projected results from the calls, references and Explore tools. Of the 51 results that lost
it:

- 11 kept the row array but not `page`;
- 40 picked named row fields or aggregated them, which no placement survives.

Agents peek at the head of a row array (`rows[0]`, `slice(0, k)`) far more often than at its
tail. The [design note](../../design/1790-completeness-survives-projection.md) has the
counts.

## The marker

A list with a completeness summary carries one compact marker on the first row of that
relation on the page:

```
native call rows:                  list:{scope:"nativeCalls", status:"complete"|"partial", gapDocuments:UInt}
reference and observed-user rows:  list:{status:"complete"|"partial", gapDocuments:UInt}
```

- **Values.** `status` and `gapDocuments` are the same fields of the summary the marker
  names, on every page, in both detail modes and whatever `compact` is. The marker adds no
  evidence and never disagrees with its source.
- **No cursor.** The marker claims nothing about rows past the page. `page.nextOffset` is
  the only continuation, and it continues the page's whole stream, not any one array, view
  or relation.
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#where-it-is).*
- **Scope.**
  - A call marker's `scope:"nativeCalls"` says its status is the native call relation's
    (#1674). It does not cover producer-reference rows, which can share the array (#1684,
    #1690).
    *Amended by [#2116: `callers` lists the uses of every declaration](2116-uses-of-every-declaration.md).*
  - A producer-reference row never carries a marker.
  - *Amended by [#1690: the marker rides on the first call row, native or producer](1690-producer-call-rows.md#call-lists).*
  - A reference marker's scope is its row's `view`. An observed-user or `trellis_references`
    marker's scope is the one relation its rows belong to. These markers have no `scope`
    field.
- **Where:**
  - `trellis_incoming_calls`: `data.callers[0]`. `trellis_outgoing_calls`: `data.calls[0]`.
    Both come from `data.completeness`. Neither marks `data.references.items`.
  - `trellis_references`: the first row of each non-empty paged array of the page (`modules`,
    `production`, `tests`, `unresolved`, `externalPackages`, or `groups` when grouped), from
    `data.completeness`.
  - Explore `callers` and `callees` sections whose `meta.native.incoming` or `outgoing` carries
    `completeness`: the first `incoming_call` or `outgoing_call` row of the page, inside its
    `row`.
  - Explore `references` sections: the first row of each `view` on the page, from
    `meta.references.out.completeness` or `meta.references.in.completeness`.
  - Observed users: the first `observed_user` row of a page, from
    `meta.references.users.completeness`.
- **Nowhere else.** No other row carries `list`, and compact `meta.defaults` (#1672) never
  holds it. These carry none:
  - an empty array, or one with no row of the marked relation (for example, a page that
    starts in the producer segment, or a `segment:"producer"` page).
    *Amended by [#1690: this holds only for a page without a call row](1690-producer-call-rows.md#call-lists)*;
  - call graphs;
  - an endpoint's structural callers;
  - every other section and tool.
- **Size and fit.**
  - A call marker is at most 82 bytes of JSON, and at most 68 on outgoing calls, whose
    `gapDocuments` is 0 or 1. Any other marker is at most 60. Each figure counts the key and
    comma.
  - Every fitter charges the marker to its row before choosing where the page ends. That
    includes `trellis_references`' grouped package descriptors and its single-row
    continuation check.
  - The lone-row rules are unchanged.

*Amended by [#1795: a `textual` status for incoming calls](1795-textual-completeness.md).*
*Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#where-it-is).*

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
names the limits. That covers every tool, the call graph included:

- "Not seen by a name match: …" for callers;
- "Not seen: …" for callees;
- "Structural conventions are not compiler resolution; see limitations." for references.

`limits` is unchanged and still names them as codes. This holds in every tool and both
detail modes.

*Amended by [#1690: a note names the producer calls its counts leave out](1690-producer-call-rows.md#call-lists).*

## Unchanged

- Every other summary field, and where each summary sits.
- Labels and warnings, including `coverageIncomplete`.
- `referenceCoverage` (#1684), which describes a different relation.
- Paging order and semantics, bounds, tool descriptions and the advertised envelopes.
- The call graph, apart from its shorter note.

## Payload

The acceptance covers Explore and compares a **fixed retained payload**. The supervisor, who
wrote #1790's acceptance line, clarified on 2026-12-20 that completeness overhead must not
grow, and that pages need not hold fewer rows. For the same retained rows and hints, every
Explore response is no larger than its pre-#1740 shape.

*Amended by [#1795: a `textual` status for incoming calls](1795-textual-completeness.md).*

Against that shape, each completeness header saves its note's fixed sentence and carries at
most one marker on the page:

| Header | Saved | Largest marker |
|---|---:|---:|
| Native callers | 117 bytes | 82 |
| Native callees | 77 bytes | 68 |
| Reference views and users | 69 bytes | 60 |

So every Explore response that carries completeness is smaller than the pre-#1740 shape of
the same retained payload, whatever its counts.

A greedy fit may use the saving to keep another row or hint. Each Explore call's total bytes
stay bounded by the unchanged page caps: the 24,576-byte architecture page target and the
49,152-byte full-detail frame.

The bound does not cover standalone `trellis_references`. Its page marks each non-empty paged
array, so a page with several arrays can grow by up to 125 bytes, within its unchanged caps.

## Catalog

The full output schemas change:

- They add a closed `ListStatus` definition.
- They add an optional `list` property, referring to `ListStatus`, on:
  - `IncomingCaller`, `CompactIncomingCaller`, `CallItem` and `CompactCallItem`;
  - the paged row definitions of `trellis_references`.

  `ReferenceItem` is unchanged.
- They remove `completeness` from the call lists' and `trellis_references`' `data.page`.

Explore's full schema is unchanged: the rows that carry a marker are open objects in it. The
full Explore entry stays at 11,335 of 12,288 bytes (#1684). The full catalog grows by about
280 bytes, within #1725's headroom.
