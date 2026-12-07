# Amendment (#991): compact rules evidence

- **Issue:** [#991](https://github.com/SquashMerge/trellis/issues/991)
- **Owner ruling:** none on the text; it implements the scope the owner approved for [#991](https://github.com/SquashMerge/trellis/issues/991) (0.3, assigned to trellisbot 2026-12-05)
- **Date:** 2026-12-06
- **Ratification:** Ratified by the supervisor on 2026-12-07 under the owner's amendment-ratification delegation (2026-11-08): it implements #991's owner-approved scope (opt-in `compact` on `trellis_rules_check` and `trellis_rules_explain`, and a compact CLI check format). Text reviewed against the implementation at c7613499 (PR #1568)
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

Reviewer measurements at `4695befd`: one semantic entry is 1,910 bytes full
versus 624 compact. Explain with 50 rows returns `response_too_large` in full
mode and one 32,898-byte frame in compact mode. Check with 50 instances takes
4 full pages versus 3 compact pages. The catalog frame is 245,980 bytes modern /
245,923 legacy against the 253,952-byte cap (7,972 bytes modern headroom).
These are measured examples, not a universal 50-entry promise for arbitrary
spellings and paths. Updating describe's version constant from 45 to 48 does
not change the serialized frame length.
