# Amendment (#991): compact rules evidence

- **Issue:** [#991](https://github.com/SquashMerge/trellis/issues/991)
- **Owner ruling:** [review requesting compact byte fitting and contract update](https://github.com/SquashMerge/trellis/pull/1568#pullrequestreview-6209507396)
- **Date:** 2026-12-06
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Architecture references and reviewed rules](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129), [CLI JSON](../../rules.md#cli-json)

`trellis_rules_check` and `trellis_rules_explain` accept optional strict boolean
`compact` (default false). CLI rules check accepts `--format compact`; JSON stays
the default. No CLI explain is added. Diff and rules_for have no RuleEvidence
and remain unchanged. The catalog toolVersion becomes 48, reserving earlier
integration versions for #1478 and #1543.

[The exact compact projection](../../rules-compact-output.md) defines retained
fields, omitted proof fields and caller/owner deduplication. Input validation,
evaluation, persistence and proof generation are unchanged. Missing and null
values keep their full semantics except the stated redundant navigation removals.
Projection precedes semantic basis interning and byte fitting; semanticBases is
empty and page boundaries can change. Concatenated membership, order, filters,
counts and omittedEvidence remain unchanged. Compact nextCall hints include
`compact:true` and their closed schema admits that field.

Review measurements before this repair were 1,729 bytes full versus 949 projected
for one semantic entry, and 245,823 modern / 245,766 legacy catalog frame bytes
against the 253,952-byte cap. These are baseline measurements, not post-repair
results. Regenerated fixture validation supplies the current catalog cap check;
post-repair measured sizes must be recorded before review clearance. Full results
can exceed the cap where 50 compact evidence entries fit. No universal 50-entry
promise applies to arbitrary spellings and paths.
