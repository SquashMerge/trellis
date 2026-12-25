# Amendment (#1687): a graph answer's `partial` and `coverageIncomplete` follow its own sites

- **Issue:** [#1687](https://github.com/SquashMerge/trellis/issues/1687)
- **Owner ruling:** none yet. The owner approved building [#1687](https://github.com/SquashMerge/trellis/issues/1687), and the supervisor approved the design on 2026-12-15. The design uses #1674's scoping for the contract-v1 record, the envelope repeats the result, external boundaries count as proven, a deadline cut sets `partial`, a byte-fitted prefix reuses the uncut probe, and a zero-site evidence row no longer sets `partial`. This changes a ratified contract-v1 record, so the owner must ratify it.
- **Date:** 2026-12-15
- **Ratification:** Ratified by the owner on 2026-12-15 (relayed by the supervisor): contract-v1 `GraphResult.partial` and `coverageIncomplete` take #1674's answer-scoped rule, so a failed or partial semantic tuple, or a zero-site evidence row, no longer marks a graph partial on its own, while unmeasured candidate source, unproven sites and edges, graph bounds and a deadline cut still do.
- **Amends:** [Rooted graph answers](../../semantic-evidence/contract-v1.md#rooted-graph-answers), [Warning completeness (warnings-v1)](../../semantic-evidence/contract-v1.md#warning-completeness-warnings-v1), [Worked warning checks](../../semantic-evidence/contract-v1.md#worked-warning-checks), [Historical evidence scope](../../semantic-evidence/contract-v1.md#historical-evidence-scope), [`trellis_call_graph` (#40)](../../mcp-readonly-pilot-contract.md#trellis_call_graph-40), [#1674 Labels](../mcp-readonly-pilot-contract/1674-answer-completeness.md#labels), [#1701 A deadline cut answers the graph built so far](../mcp-readonly-pilot-contract/1701-call-graph-partial-on-deadline.md#a-deadline-cut-answers-the-graph-built-so-far), [#1598 bounded caller traversal](../mcp-readonly-pilot-contract/1598-call-graph-callers.md#amendment-1598-bounded-caller-traversal)

`toolVersion` is **69**, the value #1701 also takes: under the owner's 2026-12-16 rule,
`toolVersion` is bumped once per merge batch. No schema changes. What changes is the meaning
of `data.result.partial` and `data.result.warnings`, and the envelope's `warnings`.

#1674 scoped the call graph envelope's `partial` and `coverageIncomplete` to the answer's own
sites, through `data.completeness`, but kept the contract-v1 `GraphResult` in `data.result`
unchanged. That record still set `partial:true` and `coverageIncomplete` whenever any returned
document's selected coverage row was `partial` or `failed`. On this repository that is almost
every Rust document, because of opaque macro token trees (#1637). So `result.partial` disagreed
with the envelope on the same answer. The browser's Sequence view showed the same
document-level warning. This amendment gives the record the envelope's scoping, so the two
agree by construction.

## `GraphResult.partial`

`partial` is true if and only if one of the following holds:

- the graph's own bounds cut it: `truncated` (a depth, node, call or response-byte frontier), or
  filtering omissions (`omitted.filtered > 0`);
- an edge is a boundary for any reason except `external`. That covers `unresolved`, `ambiguous`,
  `dispatch`, `stale`, `missingEvidence` and `nodeLimit` (which also has its frontier). In
  caller mode it also covers an `evidence` frontier that cuts sites (`omitted.evidence > 0`,
  #1598). A zero-site evidence row doesn't set it (see below);
- the call deadline cut the expansion (#1701), leaving nodes' relations unsearched;
- unmeasured native source could hold a site of an expanded node (see below);
- a historical semantic overlay (`semanticProjections`) is returned, as before.

*Amended by [#1855: a `closure` frontier row also sets it](../mcp-readonly-pilot-contract/1855-graph-through-closures.md#stopping-at-a-closure).*

It no longer depends on any coverage row's state. An `external` boundary is a proven site: its
fresh binding names the external target, as #1674 counts it in `boundSites`. A stale or possibly
stale external binding is a `stale` boundary and stays unproven.

`false` still never asserts runtime completeness. The relation's `limits` (aliases, function
values, re-exports, dynamic dispatch, implicit calls, procedural macros) are outside the name
and call model, as #1674 says.

## Unmeasured source of the expanded nodes

These are #1674's gap documents with #1701's scope. A document counts when its selected native
tuple left source unmeasured that could hold a site of a node the graph searched below the
requested depth:

- **callee mode:** a call inside the node's own range;
- **caller mode:** a call spelled with the node's name, in its searched scope and within the
  `app` filter's files.

The unmeasured regions and probes are #1674's, without change. A node at the depth bound, a
dispatch target admitted without expansion, and a node the deadline left unsearched are not
probed: their sites lie outside the answer, and the bound or the deadline already makes it
`partial`.

The store probes these documents after evaluation. The engine applies the probe's result to the
record. This is the one input that comes from outside the returned rows. The rule "evaluate
only the returned request, coverage, provenance, and bindings on returned edges" still holds
for every other warning.

A response-bytes reduction (`truncationReason:"response_bytes"`) is a prefix of the uncut
answer. It reuses the uncut answer's probe, as the envelope's `completeness` already does.
Nodes left out of the prefix can therefore still contribute gap documents. This can only
over-report, and only on an answer that is already `truncated` and `partial`.

## `coverageIncomplete` (warnings-v1)

`coverageIncomplete` is required if and only if the gap set above is not empty. It has null
provenance and is first in the contract order. Its message gives the count and the first place:
`Unmeasured source in N searched documents could hold a site of this answer; first at
path:line`. A selected `partial` or `failed` row alone no longer requires it. An unsupported
requested role represented by a selected `partial` row no longer requires it either.

The other warnings-v1 codes and their triggers are unchanged. The coverage rows themselves are
unchanged too: every relevant row, selected or not, is still returned, and a missing required
row still makes the result invalid.

## Why a semantic tuple's state no longer counts

A `partial` or `failed` semantic tuple can't hide a site that native measurement saw. Native
measurement, not the semantic producer, finds the sites, so the scoped rule still reports every
place a call could be missing:

- **A failed tuple** publishes no claims for its document. Every measured call there is unbound:
  in callee mode, a `missingEvidence` boundary edge; in caller mode, a site cut by its evidence.
  Either way it is unproven, so the answer is `partial`.
- **A partial tuple** leaves the calls it didn't bind unbound in the same way. The calls it did
  bind are proven by their own fresh bindings. A capped or invalid-range document publishes no
  claims, so all its calls are unbound.
- **Opaque macro and attribute token trees** are unmeasured native source, recorded as gaps of
  the native tuple, and are probed. A site hidden in one counts as a gap document.
- **A document the graph returns with a failed tuple but no unbound site** (for example a root
  with no calls, or a historical declaration proof) contributes no site the answer could be
  missing. It still returns its coverage row and its provenance and `staleEvidence` warnings,
  as before.

A selected native tuple that is `partial` or `failed` counts only through its unmeasured
regions, as #1674 defines them.

## Zero-site evidence rows (supersedes part of #1598)

#1598 says that "evidence cuts set `partial`", including an `evidence` frontier row with
`omittedCalls` 0. The engine writes such a row when a caller graph's node has no usable
semantic tuple in its own document (failed, missing, pending or stale). The row says that
"zero known sites cannot establish absence".

For zero-site rows this amendment supersedes that sentence. Such a row no longer sets
`partial`. It stays in `frontier` and still names the node and its `boundaryReason`.

The reason is the same as for semantic coverage state. A caller graph's sites are native name
matches in the callers' documents, plus #1674's gap probes of unmeasured source. A failed or
missing tuple in the node's own document hides none of them. Any name match in another
document is still counted as an unproven site, cut by the same evidence row
(`omittedCalls > 0`), so the answer stays `partial`. With no name match and no gap document,
the answer can't be missing a site, apart from the relation's fixed `limits`. Since #1674 the
envelope's `completeness` already counts only `omitted.evidence`, so this keeps the record and
the envelope in agreement.

## Historical evidence scope

The sentence "warnings-v1 applies unchanged to the returned rows: a selected `failed` or
`partial` row triggers `coverageIncomplete`" becomes: the returned rows trigger
`staleEvidence` as before. A historical `r1` row, and the requested revision's `failed` row
beside it, add no `coverageIncomplete`. The requested revision's calls in that document are
unbound, and so unproven. "A `partial` `r1` row signals its uncertainty through
`coverageIncomplete`" no longer holds. Its uncertainty reaches the answer only through unbound
sites and unmeasured native source.

## Worked warning checks

- **Check 1 (syntax only)** is unchanged.
- **Check 5** becomes: a selected `partial` coverage row and an unselected `unsupported` row,
  with no gap documents and no other trigger, give `partial=false` and `warnings=[]`. The same
  answer with one gap document gives `partial=true` and warning keys
  `[(coverageIncomplete,null)]`. A depth frontier alone still gives `partial=true`,
  `truncated=true` and `warnings=[]`.

The example corpus's history answers change with this rule. `history-changed`, `history-zero`
and `history-other-producer` become `partial=false` without `coverageIncomplete`. Their only
cause was the requested revision's `failed` semantic row, and none of them has an edge or a
frontier. `history-unchanged` keeps `partial=true` through its `missingEvidence` edge and loses
`coverageIncomplete`.

The reference checker (`tools/semantic-contract`) doesn't probe source. It refuses a graph
answer that returns a selected `partial` or `failed` native row (`GRAPH.COVERAGE`) rather than
assume an empty gap set. The v1 corpora have none.

## The MCP envelope repeats the result again

This supersedes #1674's Labels rule for the call graph and #1701's "`data.result` is
unchanged". `trellis_call_graph`'s envelope `partial` and `warnings` are `data.result.partial`
and `data.result.warnings`, as #40 first said.

The envelope `partial` equals `data.completeness.status == "partial"` or a historical overlay,
by the same scoping. The envelope's `truncated` and `truncationReason` keep their meaning,
`deadline` included.

`data.completeness` is unchanged.

## The browser's Sequence view

The Sequence view reports the warnings-v1 set of the calls it shows
(`semanticWarnings`, listed among its warnings). Its `coverageIncomplete` follows the same rule
in callee form: a document counts when unmeasured source inside the seed, or inside a body the
view expanded or searched and found empty, could hold a call. The message ends with `could hold
a call of this view`.

A body that a bound refused is not searched. The view already reports that bound as truncated
and names it among its warnings.
