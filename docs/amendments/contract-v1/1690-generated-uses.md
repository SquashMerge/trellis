# Amendment (#1690): uses that a macro expansion generates

- **Issue:** [#1690](https://github.com/SquashMerge/trellis/issues/1690)
- **Owner ruling:** extend the resident rust-analyzer driver to emit call-ness, expansion origin and triggers (owner, 2026-12-13, on [#1690](https://github.com/SquashMerge/trellis/issues/1690)); the design, accepted with the owner's rulings of 2026-12-16/17 on [#1728](https://github.com/SquashMerge/trellis/pull/1728). This is slice 5 of that design: C3, without C5.
- **Date:** 2026-12-22
- **Ratification:** Ratified by the supervisor on 2026-12-22 under the owner's amendment-ratification delegation (2026-11-08); it implements slice 5 (C3, without C5) of the owner-approved #1690 design; the one symbol-less claim for a trigger whose uses can't be placed was ratified as a correction the same day.
- **Amends:** [#1690 producer calls](1690-producer-calls.md#producer-calls), [#1684 admission and proof](1684-producer-references-in-native-gaps.md#admission-and-proof)

[Producer calls](1690-producer-calls.md) covers uses written in the source. An expansion can
also use a declaration that its source never names at that place: a `macro_rules!` body that
calls a helper, or a derive that calls a function named in an attribute. The validated sidecar
lists these as `generated` records.

## Generated uses

- **The claim.** Staged admission writes one raw claim of kind `generatedUse` for a `generated`
  record of an admitted, uncapped document. Its fact is `{symbol, call, expansion, annotated}`,
  where `annotated` is the source range of the annotated item's name, for an attribute or
  derive only. Its capture proof ID covers what a `useExtension`'s does.
- **What is left out.** A record whose symbol is of a package that is neither one of the
  checkout's Cargo packages nor one its artifact defines is not staged. It cannot name a
  declaration here. It is not a skip, and no count includes it. Only the package's name is
  compared, never its version. A symbol whose package can't be read is staged.
- **Admission.** A generated use becomes a producer use when its trigger's range is contained
  in one recorded same-version `reference` gap, the **anchor**, and in no other trigger, and
  its symbol resolves to one declaration under #1684's target rule. It never takes part in a
  native join.
- **A call.** It is a producer call when the record says `call: true` and one recorded `callee`
  gap also contains the trigger. Otherwise it is a producer reference.
- **The row.** Its `range` is the anchor's, since no source token names the target there. Its
  `expansion` gives the origin and the trigger's own range. Its roles are `["read"]`. Its
  `derivedFrom` names the `generatedUse` claim, and it has no `extensionDerivedFrom`.
- **Its owner.** For a macro invocation, the innermost measured declaration that contains the
  trigger. For an attribute or derive, the one declaration whose name range is exactly
  `annotated`; without one the owner is absent, and no containing declaration stands in for it.
- **One row.** Rows are still one per document version, range and target. A generated use and
  another proof of the same row follow the existing order: a call first, then the origin, then
  the smallest fact digest and captured proof ID.
- **An included file.** A call in a file brought in by `include!` can be listed twice: as a
  native call in that file, and as a producer call at the `include!`. The producer call is
  counted in `producerCalls`, never as a native call site.

## Skips

A staged generated use that isn't admitted is one of #1684's typed skips, at its trigger:
`CrossesReferenceGap`, `MissingReferenceTarget` or `AmbiguousReferenceTarget`. A use of a
generated member is `MissingReferenceTarget` until generated members are admitted.

- **It blocks** a reference region proof of the gap it is in, as #1684's skips do.
- **It adds nothing to `opaqueSkips`** or to any other tally. Those count source occurrences,
  and nothing is written at this place to count.
- **An unlocated skip** stands for a trigger whose `unresolvedLocal` is nonzero, or whose
  generated uses are inside another trigger. It is one `generatedUse` claim whose fact has no
  `symbol`, and it blocks the trigger's region.

## What does not change

Everything [Producer calls](1690-producer-calls.md) says about completeness, native records and
the one build the driver analysed holds for generated uses too. `producerCalls` counts the
generated calls.

## The index

The database schema is **63**, and older indexes are rebuilt, not migrated. The tables keep
their form, but a stored producer use can now be derived from a `generatedUse` claim, which a
schema-61 reader rejects as corrupt. A schema-61 index has no generated uses, and would show
none until its next catch-up.
