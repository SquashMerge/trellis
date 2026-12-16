# Amendment (#1684): references in remaining Rust macro gaps

- **Issue:** [#1684](https://github.com/SquashMerge/trellis/issues/1684)
- **Owner ruling:** [#1684](https://github.com/SquashMerge/trellis/issues/1684) phase 1 recovers proved references inside recorded native gaps without treating them as calls.
- **Date:** 2026-12-13
- **Ratification:** Ratified by the supervisor on 2026-12-16 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1684 rulings (2026-12-13: semantic evidence is first-class, producer references inside native capability gaps are admitted and never dropped when they validate and resolve), through the gate-2-approved brief, as confirmed in Prime's source review of #1721.
- **Amends:** [Decision 0019, item 9](../../semantic-evidence/decisions/0019-rust-expression-macro-measurement.md#decision), [Consequences](../../semantic-evidence/decisions/0019-rust-expression-macro-measurement.md#consequences), [#1685 residual gaps](1685-event-macros-and-matches.md#amendment-1685-measure-rust-event-format-arguments-and-matches-scrutinees), [Contract v1 #519: Rust expression macros](../../semantic-evidence/contract-v1.md#519-amendment-rust-expression-macros)

Decision 0019 item 9 and the attribute consequence no longer imply that every
producer occurrence in an opaque region stays `unsupported`. At measured spans,
ordinary exact native joins still come first. In the residual spans of Decision 0019
as amended by #1685, a producer may supply a separate, proved reference under the
[same-version containment and target rule](../contract-v1/1684-producer-references-in-native-gaps.md#admission-and-proof).
This applies to any actual recorded `reference` gap, not to a macro merely because
its form is opaque. Recovered references no longer count as unsupported occurrences;
remaining skips and independent partial reasons keep their existing effects. The
absence of skips alone does not certify coverage.

#1685's measured format arguments and `matches!` scrutinees stay measured; its opaque
fields, patterns and guards stay opaque. Native gap inventory, native partiality,
allowlists, parser and expansion bounds, occurrence IDs, and the sequence-view
boundary do not change. The new proof neither expands a macro nor supplies a call,
control region, expansion origin, trigger or generated member.
