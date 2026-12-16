# Amendment (#1701): call graphs answer what they built by the deadline, and name what is unproven

- **Issue:** [#1701](https://github.com/SquashMerge/trellis/issues/1701)
- **Owner ruling:** none yet; the supervisor approved the design on 2026-12-14 (partial on deadline at the MCP level only, `GraphResult` and contract v1 unchanged; at most five named unproven groups)
- **Date:** 2026-12-14
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [`trellis_call_graph` (#40)](../../mcp-readonly-pilot-contract.md#trellis_call_graph-40), [#1674 The summary](1674-answer-completeness.md#the-summary)

`toolVersion` is **69** (previously 68, #1700 by #1715).

In the 2026-12-14 benchmark, a depth-1 caller graph of a declaration with 233 callers failed
`deadline_exceeded` every time, while `trellis_incoming_calls` answered the same question in
well under a second. Agents then rebuilt the answer by grep. A depth-3 caller graph reported
`partial`, with 139 unproven sites in 134 gap documents, while `trellis_incoming_calls` for its
root reported `complete`, and agents did not trust it. This amendment makes a deadline cut a
bounded answer, names what is unproven, and scopes the gap probe to the nodes searched.

## A deadline cut answers the graph built so far

The expansion runs to a soft budget: the call's deadline less a reserve of 1.5 seconds for
the returned evidence, the unmeasured-source probe and the projection. When the budget runs
out, the expansion stops where it is and the call succeeds with what it built:

- **Prefix guarantee.** Each edge is admitted only after every admitted node has been
  inspected, so the edges answered are exactly the first edges of the uncut answer, in the
  same order, with the same nodes and evidence. Candidates found but not yet admitted are
  dropped, not reported as edges.
- **`data.result`** is the contract-v1 `GraphResult` of that graph, computed by the contract's
  own rules over what was built. It is unchanged: no new frontier reason, and `truncated` keeps
  its contract-v1 meaning. The frontier and omission counts of a node whose inspection the
  budget interrupted cover only the sites it reached.
- **The envelope** sets `truncated:true` and the new `truncationReason:"deadline"`, which
  takes precedence over `response_bytes` and `limit`. `partial` is true.
- **`data.completeness`** is `partial` with `truncated:true`. Its note says that the deadline
  cut the expansion and how many nodes' relations were not searched. `unexpanded` names them.

*Amended by [#1687: a graph answer's `partial` and `coverageIncomplete` follow its own sites](../contract-v1/1687-graph-partial-scope.md).*

Cancellation and the call's own deadline still abort the call as before: a cancelled call
sends nothing, and a call whose deadline passes before it can answer, including during the
reserve, fails `deadline_exceeded` (retryable). All of the existing bounds still apply.

## Completeness names what is unproven

The call graph's `completeness` adds three required fields. The other tools' `completeness`
is unchanged.

```
unproven:[{syntaxId:SyntaxId, lookupKey:string|null, reason:BoundaryReason, sites:UInt}] (at most 5),
unexpanded:[{syntaxId:SyntaxId, lookupKey:string|null}] (at most 5),
unexpandedNodes:UInt
```

- **`unproven`** groups the answer's `unprovenSites` by node and boundary reason, largest
  first, then in node order. A caller graph's group is the node the sites would call, from its
  `evidence` frontier. A callee graph's group is the node that owns the cut edges. Groups of
  zero sites are left out. The groups sum to `unprovenSites` when there are at most five.
- **`unexpanded`** lists, in node order, the returned nodes whose relation a deadline cut left
  unsearched. This includes a node whose inspection it interrupted. `unexpandedNodes` counts
  all of them; it is 0 without a deadline cut.
- **`lookupKey`** is the node's stable lookup key, when it has one, for a follow-up
  `trellis_incoming_calls`, `trellis_outgoing_calls` or narrower graph.

## Gap documents come from the nodes the graph searched

#1674's `gapDocuments` for a call graph counts "every returned node but those cut at the
requested depth". The reader took a node as cut only when it had a `depth` frontier row. A node
at the requested depth with no name-matched sites has no such row, so its name or range was
probed, although its sites would lie one step past the answer. Now only the nodes whose
relation the graph searched below the requested depth are probed. That excludes every node at
the depth bound, a dispatch target admitted without expansion, and a node a deadline left
unsearched. Both modes probe as #1674 says.

The benchmark's gap documents were not caused by this. Its graph expanded nodes with common
names, such as a `run` method, two `build` functions, `of` and `drop`. Unmeasured macro token
trees across the repository spell those names, and those sites are unproven too. Under #1674's
conservative name probe, those documents could hold a site of the answer. `unproven` now names
these nodes, so an agent can check just them.

## Cost

A caller graph reads each document lean (#1617 for sites, now for nodes too). It reads the
document's native facts and selected semantic coverage, each proven caller site's own call
evidence, and each returned node's declaration-fact proofs by key. It never reads a
document's whole semantic tuple. The answer is byte-identical to the previous reading.
Callee graphs are unchanged.

## Catalog

Only `trellis_call_graph`'s full output schema changes (`--full-output-schemas`).
`Completeness` adds the three fields, and the envelope's `truncationReason` adds
`deadline`. The default advertised envelope, which names only top-level fields, and the tool
description are unchanged.
