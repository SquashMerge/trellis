# Amendment (#1690): list the calls a macro expansion generates

- **Issue:** [#1690](https://github.com/SquashMerge/trellis/issues/1690)
- **Owner ruling:** the design, accepted with the owner's rulings of 2026-12-16/17 on [#1728](https://github.com/SquashMerge/trellis/pull/1728). This is slice 5 of it: D1 to D5 for generated uses.
- **Date:** 2026-12-22
- **Ratification:** Ratified by the supervisor on 2026-12-22 under the owner's amendment-ratification delegation (2026-11-08); it implements slice 5 (D1 to D5 for generated uses) of the owner-approved #1690 design; the null `calleeText` was ratified as a correction the same day, and so was where a derive's calls are listed.
- **Amends:** [#1690 call lists](1690-producer-call-rows.md#call-lists)

[Generated uses](../contract-v1/1690-generated-uses.md) are rows of the producer segments, in
the same order, pages and counts as the others.

- **Which rows they are.** `expansion.origin` is `definitionBody` when the name is written in a
  `macro_rules!` or `macro` definition. `generated` means the call isn't written at this place:
  a procedural macro or derive wrote it, or `include!` brought it in.
- **Where they point.** `range`, `lines` and `line` are the macro invocation's, attribute's or
  derive's recorded gap, not a name. `calleeText` is null, because the callee is not written
  there.
- **A derive's calls are at the derive.** A function that a field attribute names, such as serde's
  `deserialize_with = "f"`, is called by code the derive generates. Its row is at the
  `#[derive(...)]` of the type, not at the field's attribute, and the caller shown is the type.
- **Proofs.** `provenance` names the `generatedUse` record of such a row.
- **Gap candidates.** Such a row never sets a candidate's `producerCall`, which needs the
  candidate to be exactly the callee.
- **Catalog.** `toolVersion` is **78**.
