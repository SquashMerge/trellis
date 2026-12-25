# Amendment (#1598): bounded caller traversal

- **Issue:** [#1598](https://github.com/SquashMerge/trellis/issues/1598)
- **Owner ruling:** The [2026-12-08 ruling](https://github.com/SquashMerge/trellis/issues/1598#issue-6861035857) adds transitive caller graphs to `trellis_call_graph`.
- **Date:** 2026-12-08
- **Ratification:** Ratified by the supervisor on 2026-12-08 under the owner's amendment-ratification delegation (2026-11-08): it implements the owner's #1598 ruling. Text cleared by Prime2 at 7e5e2b05 (PR #1616)
- **Amends:** [`trellis_call_graph` (#40)](../../mcp-readonly-pilot-contract.md#trellis_call_graph-40)

`toolVersion` is **51** (previously 49, [#1590](1590-small-output-schemas.md); #1597 takes 50).
`trellis_call_graph` adds the optional `direction: "callees" | "callers"` input.
Omission and explicit `"callees"` return the existing response unchanged.
`"callers"` is echoed in both `data.requested` and `data.result.request` and
answers the impact question, “which functions reach X within N calls?”, in one call with `depth:N`.

*Amended by [#1684: add a bounded reference sample and separate reference coverage beside the native result in both directions](1684-producer-references-in-native-gaps.md#directional-lists-and-graphs).*

Caller expansion walks the selected native name matches that
`trellis_incoming_calls` labels `boundHere` on the same admitted snapshot:
the selected producer has a fresh, exact, direct or constructor binding to
the declaration being expanded. Name-only matches, stale evidence, and dispatch
or other unproven bindings do not establish edges. A fresh binding to a
different declaration is excluded, as in `trellis_incoming_calls`. The
standalone tool and its name-match limitations are unchanged. `app` restricts
the reached caller's stored file, `includeTests` admits stored test callers
(production only by default), and `includeExternal` cannot add an external
caller. Both filters apply to each name match's stored caller path and role
before its evidence is read, so `omitted.filtered` counts the candidate sites
they remove, including a site whose binding would have placed it elsewhere,
at every expanded node and at the depth frontier, with the usual `filtered`
frontier row and `app` or `includeTests` hint.
The selected root is always retained.

Edges still point from the measured caller to the callee; depth is the shortest
distance from the root in the requested traversal direction. Each node is
emitted once, including when reached through a cycle, and all admitted edge
groups are retained. At `maxNodes`, an edge may report a caller ID without
admitting the caller node, with a `nodeLimit` boundary and frontier entry
anchored at the expanded callee. The existing bounds, grouping, compact
defaults, ancestor-closed response prefix, `omitted` counts and
`responseOmitted` node/edge counts still apply. In caller mode the `depth` count
reports each frontier node's unread candidate caller sites, the name matches the
filters keep, as callee mode counts a frontier node's unread calls; their
bindings are not read, so the count can include sites that are not callers.

*Amended by [#1855: the walk goes through a closure to its function](1855-graph-through-closures.md).*

When evidence prevents expansion, a `frontier` row with `reason:"evidence"`
identifies the node whose callers could not be fully established, gives the
`boundaryReason`, and counts the known candidate sites cut in `omittedCalls`.
Zero means the evidence gap does not have any counted site, not that the node
has no callers. `omitted.evidence` sums those sites in caller mode. Evidence
cuts set `partial`; `truncated` continues to report only bounds. The existing
response-byte reduction retains frontier rows for retained nodes and reports
its own omissions separately.

*Amended by [#1687: a graph answer's `partial` and `coverageIncomplete` follow its own sites](../contract-v1/1687-graph-partial-scope.md).*
