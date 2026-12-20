# Amendment (#1793): no reference credit for Rust native gaps

- **Issue:** [#1793](https://github.com/SquashMerge/trellis/issues/1793)
- **Owner ruling:** no new ruling. It restores the guarantee in [#1684's ruling](1684-producer-references-in-native-gaps.md#reference-coverage) that `referenceCoverage.gapDocuments` counts every document still uncovered, under the owner's direction that completeness reports be sound. The defect was found in Prime's review of the [#1789](https://github.com/SquashMerge/trellis/issues/1789) design ([#1791](https://github.com/SquashMerge/trellis/pull/1791)).
- **Date:** 2026-12-19
- **Ratification:** Ratified by the supervisor on 2026-12-20 under the owner's amendment-ratification delegation (2026-11-08). It implements the owner's 2026-12-19 sound-only ruling for completeness, and Prime cleared the source at 9b8e6333.
- **Amends:** [#1684 reference coverage](1684-producer-references-in-native-gaps.md#reference-coverage), [#1690 design C5](../../design/1690-producer-callness-and-reference-paging.md#c5-call-coverage-needs-a-positive-proof)

## Rust gaps earn no reference credit

#1684's credit checks the admitted claims, skips and omitted native claims in a region.
It has no inventory of the uses in the region's source, so it cannot tell a region with
no uses from one holding a use that rust-analyzer never emitted. Two such uses, captured
in `tests/fixtures/scip-rust-analyzer-unemitted-references`:

- an unresolved bare name in a macro invocation, such as `keep!(Present)`: no occurrence
  and no diagnostic;
- an implicit capture in a format string, such as `format_args!("{Present}")` with an
  imported `const`: no occurrence inside the literal, though the capture resolves.

So **a Rust native gap region earns no reference credit**. Both reference reads, the
directional and graph `referenceCoverage` and the file-level references of #1688, treat
it as uncovered under the #1674 and #1688 rules, whatever settlement published for it.
The reads withhold the credit, so a seal stored before this amendment, or inherited by a
later revision through a delta, discharges nothing either. Reference and call inventories
stay separate: this changes only the `reference` inventory's credit.
This supersedes, for Rust documents, "subtract only matching proof" in
[#1684's reference coverage](1684-producer-references-in-native-gaps.md#reference-coverage).

What does not change:
- **The rows.** Every producer reference row #1684 admits is still published and
  returned. Only the credit is withdrawn.
- **Other languages.** Their credit is unchanged: they have no construct gaps (the #1690
  measurement).
- **Publication.** Settlement still publishes region seals for Rust documents. No read
  subtracts them, and the index schema version is unchanged.

The credit stays withdrawn until a versioned driver and reader prove complete in-region
use accounting: the R1 proof in the #1789 design. That proof must account for every
eligible source use and observed expansion use, including resolved but unrepresented
ones such as format captures and delegated expansions. Absent, older or capped proof
gives no credit.

## Rust call-gap credit waits too

[#1690's C5](../../design/1690-producer-callness-and-reference-paging.md#c5-call-coverage-needs-a-positive-proof)
clause 8 requires #1684's reference credit for the same region before a `callee` gap
earns call credit. With Rust reference credit withdrawn, **no Rust call gap can pass C5**
until a ratified replacement, the R1 in-region use accounting above, supplies that
reference proof. C5 credit is not implemented yet (slice 5 is unbuilt), so no code
changes for this; slice 5 must build on this rule rather than on #1684's credit.
