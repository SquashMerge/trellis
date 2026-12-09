# Amendment (#1617): external-bound name matches are not caller evidence cuts

- **Issue:** [#1617](https://github.com/SquashMerge/trellis/issues/1617)
- **Owner ruling:** The [#1617 issue body](https://github.com/SquashMerge/trellis/issues/1617#issue-6882665821) asks that a site whose stored binding is `external` be neither read nor counted as an evidence cut, so that `omitted.evidence` means "could not prove", not "proved to be something else".
- **Date:** 2026-12-09
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [`trellis_call_graph` (#40)](../../mcp-readonly-pilot-contract.md#trellis_call_graph-40)

This changes the evidence-cut paragraph of the [#1598 amendment](1598-call-graph-callers.md).
It changes no field, so `toolVersion` stays **51**.

In caller mode, a name match whose selected producer binds it freshly to an
`external` target is excluded, like a fresh binding to a different declaration:
it proves a target outside the repository, so it is neither a caller nor an
evidence cut. It adds to no `frontier` row and no `omitted` count. A stale,
possibly stale or older-basis `external` binding proves nothing current, so it
still cuts the expanded node with `boundaryReason:"external"`.

`omitted.evidence` and an evidence row's `omittedCalls` therefore count only the
candidate sites whose binding could not be proven either way: missing, pending,
stale, unresolved, ambiguous, dispatch and non-fresh `external` evidence. Zero still
does not prove the node has no callers.

Each kept name match is classified from its own call's binding. A site's
document is read in full only when the site proves a caller, for the returned
node, edge and evidence. `trellis_incoming_calls` is unchanged: it still lists
every name match, including `external` ones.
