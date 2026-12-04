# Amendment (#943): local wrapper arguments

- **Issue:** [#943](https://github.com/SquashMerge/trellis/issues/943)
- **Owner ruling:** [Continue the local-wrapper repair and contract amendment](https://github.com/SquashMerge/trellis/pull/1476#issuecomment-7400785057), following the [delegated review requirements](https://github.com/SquashMerge/trellis/pull/1476#pullrequestreview-6144900418)
- **Date:** 2026-12-04
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Interface evidence amendment: JavaScript and TypeScript (#855)](../../semantic-evidence/contract-v1.md#interface-evidence-amendment-javascript-and-typescript-855)

A match whose client path is propagated through one source-resolved local wrapper is
`wrapperInferred`, including an identity wrapper that adds no prefix. This extends
#855's prefix-only meaning; the four values, their precedence, and all other sources'
confidence rules are unchanged. Existing direct/body evidence is retained, so a
zero-argument wrapper can have a separate inferred call-site row beside its direct
body row.

The acceptance and rejection rules are specified in the local-wrapper bullet of
[endpoint extraction](../../architecture-view.md). An unreadable method never
matches a route. Missing or rejected propagation is absence of evidence, not proof
that a route is unused. Precision takes precedence over recall.
