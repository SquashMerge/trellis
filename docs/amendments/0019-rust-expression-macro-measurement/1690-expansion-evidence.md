# Amendment (#1690): what a producer says about calls in residual Rust gaps

- **Issue:** [#1690](https://github.com/SquashMerge/trellis/issues/1690)
- **Owner ruling:** the design, accepted with the owner's rulings of 2026-12-16/17 on [#1728](https://github.com/SquashMerge/trellis/pull/1728). This is slice 4 of it.
- **Date:** 2026-12-21
- **Ratification:** Ratified by the supervisor on 2026-12-21 under the owner's amendment-ratification delegation (2026-11-08); it implements slice 4 (C1, C2, C6, and D1–D5 for producer calls) of the owner-approved #1690 design.
- **Amends:** [Decision 0019](../../semantic-evidence/decisions/0019-rust-expression-macro-measurement.md#decision)

A macro outside the allowlist, such as `json!` or `params!`, stays a whole-invocation gap, and
native measurement of it does not change. The resident rust-analyzer driver expands it in the
one build it analyses, and says which of the uses it resolved there are calls. Trellis reports such a call as a
[producer call](../contract-v1/1690-producer-calls.md#producer-calls), labelled as producer
evidence with the macro that expanded, and never as a measured call. The macro's gap stays
recorded and still counts in every native completeness answer.
