# Contract amendments

From #1388 on, each new amendment to a contract or decision is its own file in this
directory, linked from the rule it changes. Two PRs that amend the same contract then
add different files and change different lines, so they merge without conflict.

Amendments made before #1388 stay where they are, as sections of their contract or
decision files. Whether they move here is the owner's choice, in one mechanical PR.

## Where a new amendment goes

`docs/amendments/<contract>/<issue>-<slug>.md`. `<contract>` is the file name, without
`.md`, of the contract or decision it amends, for example `mcp-readonly-pilot-contract`,
`rules`, `local-topology`, `architecture-view`, `contract-v1` or
`0009-checkout-worker`. `<issue>` is the issue it resolves, and `<slug>` is a few
lowercase words joined by `-`.

The file starts with its title and status header:

```markdown
# Amendment (#1400): a short title

- **Issue:** [#1400](https://github.com/SquashMerge/trellis/issues/1400)
- **Owner ruling:** what the owner ruled, with a link to the ruling
- **Date:** 2026-11-28
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport)

The amendment's text, as an in-file amendment section would have said it.
```

- **Date** is the owner ruling's date, as `YYYY-MM-DD`.
- **Ratification** says where it stands. When it is ratified, change this line in the
  amendment's own file.
- **Amends** links each section the amendment changes, as `file.md#anchor` (a heading
  or an `<a id>` anchor). An amendment that changes more than one contract links each;
  it lives under the first.
- **Issue** may link more than one issue; the file name's issue is one of them.

## The pointer from the contract

In the contract, inside the section that **Amends** names, add one line right after
the paragraph, bullet or table the amendment changes. Use an inline link, with the whole
link on that line (the check reads links line by line). Not a reference-style link: its
definitions would gather at the end of the file, a shared append point again.

```markdown
*Amended by [#1400: a short title](amendments/mcp-readonly-pilot-contract/1400-short-title.md).*
```

Put the pointer at the rule, never in the contract's status paragraph or in a list
at the end of the file: those are lines every new amendment would touch. Two
amendments to the same rule still meet at that rule. That conflict is real: the second
one has to say how it relates to the first.

An amendment wins over the text that links to it, as an in-file amendment section did.
It says what it supersedes, including an older amendment it changes.

## Version bumps: once per merge batch

An amendment that changes the MCP catalog or a response states the `toolVersion` it ships
at. By owner ruling (2026-12-16), `toolVersion`, and any schema version derived with it,
is bumped once per merge batch, not once per PR:

- Every version-changing PR in the current batch carries the same value: live main's plus
  one at the batch's start. The supervisor assigns it. A batch member that changes no
  version stays version-neutral and doesn't take the batch number. A distinct schema
  version (such as the database schema) is bumped only by the members that change it,
  and they too share one batch value for it.
- When one batch member lands, the others keep their approved heads: none needs a new
  head only to rebind its version number, since identical version edits merge cleanly.
  That waives nothing else. Each member still passes the exact-head and tree gates
  (review of its exact head, and qualification of the exact composed tree it lands as).
- The batch closes when its last PR lands, and the next batch takes the following number.

So an amendment says "`toolVersion` is **N** (previously M)", where M is live main's value
at the batch's start, even when another member of the batch lands first.

## The index and the check

There is no committed index, because every new amendment would add a line at its end.
`python3 tools/amendments.py --index` prints one, grouped by contract and sorted by
issue.

The `checks` lane runs `tools/amendments.py`. It fails when an amendment's header is
missing or malformed, when the section its **Amends** link names doesn't link back to
it, or when a link in an amendment, or a link from any file in `docs/` into this
directory, doesn't resolve. Reference-style links resolve through their definitions; in an
amendment, one with no definition fails. A link inside an HTML comment or fenced code doesn't count.
