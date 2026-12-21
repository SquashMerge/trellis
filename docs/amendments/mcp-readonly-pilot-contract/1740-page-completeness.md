# Amendment (#1740): a call list's `page` repeats its completeness

- **Issue:** [#1740](https://github.com/SquashMerge/trellis/issues/1740)
- **Owner ruling:** the owner moved [#1740](https://github.com/SquashMerge/trellis/issues/1740) into milestone 0.3 ahead of the next benchmark (2026-12-17), with the direction to leave agents less unsure of Trellis's evidence; the supervisor scoped it as a compact mirror of the answer's completeness in `page`, within the discovery pins
- **Date:** 2026-12-17
- **Ratification:** Ratified by the supervisor on 2026-12-18 under the owner's amendment-ratification delegation (2026-11-08). It implements #1740, which the owner moved into 0.3 and asked to build on 2026-12-17 (the direction to leave agents less unsure of Trellis evidence). It mirrors the existing #1674 and #1688 summaries and adds no new semantics. Prime's source review cleared it at f54b37cd (issuecomment-7833798137).
- **Amends:** [#1674 the summary](1674-answer-completeness.md#the-summary), [#1700 paging](1700-call-list-paging.md#paging), [#1584 closed output and rows](1584-explore.md#closed-output-and-rows), [#1688 the summary](1688-reference-completeness.md#the-summary)

`toolVersion` is **72** (previously 71, [#1690](1690-producer-calls-and-paging.md)), the
merge batch's value. Only the full output schemas of `trellis_incoming_calls`,
`trellis_outgoing_calls` and `trellis_references` change. The tool descriptions and the
default advertised envelopes, which type `page` as a bare object (#1698), are unchanged, so
code-mode discovery stays the same size.

## Why

Code-mode agents project an answer before returning it, typically to `{page, sample}` or to
a list of rows. They keep `data.page` because they need it to continue, and they drop
`data.completeness`. In the 2026-12-17 benchmark, agents re-grepped a name they had just
queried 81 times, about 1.5M tokens. 31 of those greps, about 360k tokens, followed callers
answers whose completeness the agent's own projection had dropped. Only 7 followed an
answer whose `complete` the agent saw.

## The mirror

A call list's `page` carries `completeness` exactly where the answer carries a native
`completeness` (#1674): a copy of it reduced to its status, its cut and its counts:

```
page.completeness:{status:"complete"|"partial", truncated:boolean, boundSites:UInt,
  unprovenSites:UInt, gapDocuments:UInt}
```

*Amended by [#1790: a list's status rides on its first row; `page` no longer repeats it](1790-list-status-on-first-row.md).*

- **Where.**
  - `trellis_incoming_calls` and `trellis_outgoing_calls`: `data.page.completeness`,
    required in `data.page`, which is present on every standalone page (#1700).
  - Explore's `callers` and `callees` sections whose `meta.native.incoming` or
    `meta.native.outgoing` carries `completeness`, in both detail modes:
    `sections[].page.completeness`, beside the section's `offset`, `nextOffset` and `total`.
    This extends #1584's closed `Page` for those sections only.
  - `trellis_references`: `data.page.completeness`, required (see [References](#references)).
  - **Unchanged:** every other page. That includes the structural `callers` of an
    `endpoint` target (#1584's `endpoint_site` rows, with `meta.endpoints` and a null
    `meta.native`), which have no native completeness and so no mirror; none is made up
    for them. Other sections' pages and Explore's `data.page` are unchanged too.
- **Equal by construction.** Each field is the value of the same field of the answer's
  `completeness` (`data.completeness`, or the section's
  `meta.native.incoming|outgoing.completeness`), on every page, whatever the paging, the
  detail mode or `compact`. The mirror adds no evidence and never disagrees with its source.
- **What it leaves out.** `gaps`, `limits` and `note` stay only in the full `completeness`.
  For the mirrored relation, `gapDocuments > 0` is exactly when its `coverageIncomplete`
  applies (#1674), so the mirror keeps that signal without the warning's text. The
  signal is per relation: a multi-aspect Explore envelope's `coverageIncomplete` may come
  from another section, so each section's mirror speaks only for its own relation.
- **Cost.** About 105 bytes of JSON per page (106 for a complete page of 60 sites, 107 for
  a partial one with four-digit counts), for one answer or one native callers or callees
  section.
  It does not grow with the rows; each count is a bounded integer.

## Call graphs

`trellis_call_graph` has no `page`. The projections agents write keep `data.result` or its
`nodes`, `edges`, `frontier` and `omitted`. `data.result.partial`, which #1687 scoped to the
answer's own sites, already follows the answer's completeness (it is also true for a
historical semantic overlay), and `data.result.truncated`, `frontier` and the result's
scoped `coverageIncomplete` warning carry the cut and the gaps. So the graph is unchanged.
No top-level `complete` is added: `data.completeness.status` already sits at that level,
and a new advertised key would cost discovery bytes.

## References

`trellis_references` carries its own completeness since #1688, and its `data.page` repeats
it the same way: `data.page.completeness` holds the summary's `status`, `truncated`
(always false: the summary is the whole relation before paging), `boundSites`,
`unprovenSites` and `gapDocuments`. Like the summary, the mirror is the same on every page
of one basis and in every `groupBy` mode. `gaps`, `gapCauses`, `limits` and `note` stay only
in `data.completeness`.

*Amended by [#1790: a list's status rides on its first row; `page` no longer repeats it](1790-list-status-on-first-row.md).*

Explore's `references` section is unchanged. Its `out`, `in` and `users` headers each carry
their own completeness under `meta.references`, and its one `page` pages the rows of both
directions, so there is no single answer completeness for it to repeat.

## Catalog

The full output schemas of the two call lists and of `trellis_references` add the required,
closed `completeness` object to `data.page`, described as repeating those fields of
`data.completeness` (`truncated` is `const:false` for references, as in #1688's summary).
Explore's sections are open objects, so its schema is unchanged.
