# Amendment (#1617): external-bound name matches are not caller evidence cuts

- **Issue:** [#1617](https://github.com/SquashMerge/trellis/issues/1617)
- **Owner ruling:** The [#1617 issue body](https://github.com/SquashMerge/trellis/issues/1617#issue-6882665821) asks that a site whose stored binding is `external` be neither read nor counted as an evidence cut, so that `omitted.evidence` means "could not prove", not "proved to be something else".
- **Date:** 2026-12-09
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [`trellis_call_graph` (#40)](../../mcp-readonly-pilot-contract.md#trellis_call_graph-40)

This changes the evidence-cut paragraph of the [#1598 amendment](1598-call-graph-callers.md).
It changes no field, so `toolVersion` stays **51**.

It changes only how caller mode classifies the evidence of the name matches it
admits at an **expanded** node. The stored role and path filters, the `filtered`
count and the depth frontier are unchanged: they still count candidate sites
before any binding is read, `external`-bound sites included.

At an expanded node, a name match whose selected producer binds it freshly to an
`external` target is excluded, like a fresh binding to a different declaration.
It proves a target outside the repository, so it is neither a caller nor an
evidence cut, and it adds to no evidence row and no `omitted.evidence`.

A non-fresh `external` binding proves nothing current, so it still cuts the node
with its existing boundary reason. No reason is remapped:
- a stored stale or possibly stale proof cuts as `stale`;
- an eligible older-basis overlay whose proof is not stale cuts as `external`;
- a pending projection keeps its pending reason.

`omitted.evidence` and an evidence row's `omittedCalls` therefore count only the
admitted sites whose binding could not be proven either way. Zero still does not
prove the node has no callers.

Each admitted name match is classified from its own call's binding. A site's
document is read in full only when the site proves a caller, for the returned
node, edge and evidence. `trellis_incoming_calls` is unchanged: it still lists
`external`-bound matches, under its existing filters and bounds.
