# Amendment (#1855): the call graph goes through closures

- **Issue:** [#1855](https://github.com/SquashMerge/trellis/issues/1855)
- **Owner ruling:** on 2026-12-23 the owner decided that the walk continues **through** a closure to the function that contains it, in both directions, and that stopping there with a notice isn't enough ([#1855](https://github.com/SquashMerge/trellis/issues/1855), "Decided")
- **Date:** 2026-12-23
- **Ratification:** ratified by the supervisor under the owner's delegation, 2026-12-24
- **Amends:** [`trellis_call_graph` (#40)](../../mcp-readonly-pilot-contract.md#trellis_call_graph-40), [`trellis_outgoing_calls` (W4)](../../mcp-readonly-pilot-contract.md#trellis_outgoing_calls-w4), [Hand-reviewed contract checks](../../mcp-readonly-pilot-contract.md#hand-reviewed-contract-checks-not-executed-tests), [Rooted graph answers](../../semantic-evidence/contract-v1.md#rooted-graph-answers), [Pinned bounded priority algorithm](../../semantic-evidence/contract-v1.md#pinned-bounded-priority-algorithm), [#1598 bounded caller traversal](1598-call-graph-callers.md#amendment-1598-bounded-caller-traversal), [#1674 The summary](1674-answer-completeness.md#the-summary), [#1684 Directional lists and graphs](1684-producer-references-in-native-gaps.md#directional-lists-and-graphs), [#1687 `GraphResult.partial`](../contract-v1/1687-graph-partial-scope.md#graphresultpartial)

`toolVersion` is **84** (previously 83).

A closure owns the calls in its body, and no call names a closure. So a caller graph that
reached one stopped there, a callee graph never entered one, and both could say `complete`.

## Closures and their functions

A **closure** is a declaration of kind `anonymousFunction`: a Rust closure, a JavaScript or
TypeScript arrow function, or a Java or Python lambda. A JavaScript `function` expression with
no name has no declaration, so its calls already belong to the callable around it, or at file
level to the module.

The **nearest named function** of a closure is the innermost `function`, `method` or
`constructor` declaration around it, however many closures are between them. In JavaScript,
TypeScript and Python, when none is around it, it is the file- or class-level `variable` or
`field` whose whole value is the closure (`const load = () => …`), or is a closure around it:
callers call the closure by that name. Only the name's type and one `=` may be before the
closure, and nothing after it: in `const load = flag ? () => a() : () => b()`, neither closure
is the whole value. A known limit: a closure in parentheses, behind a cast or after a comment isn't
found to be the whole value either, so its name gets the `closure` row below. No other declaration
qualifies. A Rust `static` or a Java field does not, nor does a variable in a named class's
`static` block, or either name in Python's `a = b = lambda: …`. A known limit: a class or
`function` without a name has no declaration, so a name inside it can count as a file-level
name: `load` in `export default class { static { const load = () => … } }`.

Call and control ownership (#801) and `Call.ownerSyntaxId` are unchanged.

*Amended by [#1886: an unnamed function expression is an anonymous function](../contract-v1/1886-unnamed-function-expressions.md): a JavaScript or TypeScript `function` expression with no name is a closure too.*

## The contains step

`GraphResult.contains` is a list of `{from, to}`: the named function `from` contains the
closure `to`. The step isn't a call, since the closure may run later or never. It is not in
`edges`, counts in no `callSiteCount`, `boundSites` or `maxCalls`, and uses no level of
`depth`. A result with no step leaves the field out. Steps are in the order the walk took them.

The step says where a closure is written, not who runs it. A closure that is stored, returned
or passed on, and called somewhere else, is still linked only to the function that contains
its text. No edge or row names the place that calls it: that call goes through a value, which
is the `functionValues` limit. So a caller above the step may never run the closure, and a
`complete` answer doesn't claim that it does.

*Amended by [#2016: a call to a `const` that holds a function](../contract-v1/2016-const-functions.md): eligible plain calls can name the `const` as their proved target; the containment step from that variable to the closure is still not a call.*

- **Callers.** When the walk reaches a closure, or starts at one, it also admits the closure's
  nearest named function, at the closure's depth, and goes on to that function's callers.
- **Callees.** A function's calls are its own and those of the closures it is the nearest named
  function of, in source order. An edge's `from` is still the call's owner. A closure is
  admitted, at the function's depth, with its first emitted edge, so a closure that calls
  nothing the graph shows isn't a node. When the root is a closure, its calls include those
  of the closures nested in it, and each step starts at the root. Each call is read once: when
  such a root leads back to its own function, the function adds only the calls not yet read.
- **Closure nodes.** A closure's `declaration` carries `inClosure:true` and, in both detail
  modes, `stableLookupKey`: its nearest named function's key, or null when it has none. Its
  own `syntaxId` stays.

The bounds still apply. A closure and its function each use a node of `maxNodes`, and the
deadline covers the whole walk. Omissions of a closure's calls (depth, filters, call limit,
response bytes) are counted on its function's `frontier` rows, or on the root when the root is
the closure. When `maxNodes` leaves out an
end of a step, the step still names it, as a refused caller edge names its caller, and a
`nodeLimit` row says so:

- **Callers:** `nodeId` is the closure, `targetId` its function, and `callId` null.
- **Callees:** `nodeId` is the function, `targetId` the closure, and `callId` the call. That
  call's edge ends in a `nodeLimit` boundary unless evidence already ended it.

A response-byte prefix keeps, for each edge that starts in a closure, its step and function,
and for each closure a caller graph keeps, its function.

`includeTests` treats a closure's calls as its function's: a test function's are test calls,
unless it is the root. A call in a closure that is itself test code in a production function
is a test call, and a producer reference such a closure owns is a test reference, also when the
root is that production function.

## Stopping at a closure

A closure stops the walk where no nearest named function links it. The graph then adds a
`frontier` row with the new reason `closure`, last in the reason order. The fields not named
here are null.

- **Callers.** The walk reaches a closure with no nearest named function. `nodeId` is the
  closure, and `omittedCalls` is 0.
- **Callees.** The walk inspects a declaration that is neither a function nor a closure, and a
  closure written in it has calls. Those calls are left out, unless the closure's nearest named
  function is also inside the declaration, or the walk reads them through another node. Examples
  are a Rust `static`, a Java field, `const load = debounce(() => …)`, a local name for a
  closure, and a class or module whose own code holds one. `nodeId` is the declaration, and
  `omittedCalls` counts the calls left out. A call counts once: when several nodes hold its
  closure, only the first in node order counts it, and a node that then counts none has no row.
  No total in `omitted` includes them: those totals count what a bound or filter of the request
  cut, and no other request to this declaration brings these calls back. So zero totals don't
  mean that nothing was left out; the `closure` rows and `partial` say it.
  A closure without measured calls adds no row. Unmeasured source in it, such as a macro that
  isn't expanded, is still a gap in the declaration's range (#1674), so the answer isn't
  `complete`.

The row sets `partial`, not `truncated`, and adds no hint. The answer is then never `complete`:
`completeness.truncated` is true. When nothing else cut the graph, the note says for callers
that the walk stopped at a closure that no named function contains, and for callees how many
calls are left out, the sum of the rows. Otherwise it names the other cut, and the `closure`
rows are still in `frontier`.

`trellis_outgoing_calls` and Explore's `callees` leave out the same calls and list no row for
them. They count every call in such a closure of the declaration, also one that a graph reads
through another node. On the page that ends the list, `completeness.truncated` is true and the
note counts them, so the answer is never `complete`.
*Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#the-reasons).*

## Call lists and Explore

- `trellis_outgoing_calls` and Explore's `callees` list the same calls as the graph at depth 1:
  the declaration's own and those of its closures, in source order. A call in a closure that the
  declaration contains carries `inClosure:true`. When the declaration asked for is itself a
  closure, its own calls don't, and those of closures nested in it do. This replaces W4's rule
  that a nested callable's call is excluded. A **named** nested function's calls stay its own: a
  call of it is an edge to it.
- The producer references of a declaration's outgoing relation include those its closures own.
  When a graph's root closure leads back to its function, the references of that closure count
  for the closure only, and the function's `producerHandoff` entry has offset 0: rows may
  repeat but are never skipped.
- `trellis_incoming_calls` and Explore's `callers` still list the call sites, whose owner may
  be a closure. Asked for a closure itself, they are never `complete`: no call names it, so
  `completeness.truncated` is true, and the note says to ask for the callers of the function
  that contains it. In Explore, when the filters select no file, `completeness.truncated` is
  false and the note says that instead (#1856).
- The callee `limits` gain `functionValues`, first: a named nested function that is passed as a
  value and never called by name is not found, as with any function value.

## Catalog

The output schemas add `inClosure` on call rows and graph declarations, `stableLookupKey` on
full graph declarations, `GraphResult.contains` and the `closure` frontier reason. Inputs and
descriptions of the tools are unchanged. The index is unchanged.
