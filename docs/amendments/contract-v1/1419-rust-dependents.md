# Amendment (#1419): rust-analyzer's deltas are body-only

- **Issue:** [#1419](https://github.com/SquashMerge/trellis/issues/1419)
- **Owner ruling:** the #1419 design was approved with recommendations Q1–Q10: closed SCIP deltas from a resident driver, released per target and pinned per target, under the producer ID `rust-analyzer`, covered by the existing trusted approvals, with the conservative body-only dependents rule, kept build data, a restart on an inputs change, #1417's cadence floors with an in-band cancel, and a byte-identical harness; the driver is built from the crates.io `ra_ap_*` crates that match the pin and carries the `StaticIndex::compute_only` patch (owner, 2026-12-02; recorded on [#1419](https://github.com/SquashMerge/trellis/issues/1419))
- **Date:** 2026-12-02
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1419 rulings (2026-12-02/03: the resident rust-analyzer driver, its release and pin flow) and Decision 0017 Amendment 8 as amended by #1498, as confirmed in review.
- **Amends:** [Batch admission (#61)](../../semantic-evidence/contract-v1.md#batch-admission-61-amendment-owner-ruling-2026-10-26)

rust-analyzer resolves names across a whole crate, so the "Dependents" paragraph of
[#1416: delta batches and inherited documents](1416-delta-batches.md) is applied to its resident
driver by a conservative rule. It adds to the attestation; it relaxes nothing.

**Shape.** A document's shape is its token stream without whitespace and ordinary comments (doc
comments stay), with every *eligible* function body replaced by a placeholder. A body is
eligible unless any of these holds:
- the function is a `const fn` or an `async fn`, or its return type contains `impl Trait`;
- the function or an enclosing item (the file's inner attributes included) has an attribute
  other than `cfg` and the single-name attributes `allow`, `warn`, `deny`, `expect`,
  `inline`, `cold`, `must_use`, `track_caller`, `deprecated`, `doc` and `test`;
- the function sits inside another body or a macro's token tree;
- the body contains an item, or an attribute outside that list.

**A delta step.** A step re-emits only the documents it changed when every one of them parses
without error before and after, keeps its shape, is a module of at least one crate and only of
crates of local `lib`, `bin`, `test`, `example` or `bench` targets (not a build script, not a
proc-macro crate), and every macro call in each changed body expands, recursively and before and
after the step, to no item. A step that adds or deletes a document, or fails any of
these, escalates to a full emission from the warm server. A step that changes an input of a
build script or a proc macro needs a new server instead, which runs them again (see
[#1419: rust-analyzer's resident row runs the released driver](../local-topology/1419-rust-analyzer-resident.md)). The history per base, an unknown
base, and the empty and everything-affected rules are #1417's. The driver emits a document
alone with the inherent-impl duplicate set of the last full emission's earlier documents, as the
CLI would have built it.

**Documented limits**, which the periodic full reconciliation corrects:
- a file that is not a captured Rust document and is read by `include_str!` or
  `include_bytes!`;
- an `env!` value.

**Exactness.** A full resident emission is byte-identical to `rust-analyzer scip`. A re-emitted
document is held to the admitted-evidence bar of #1417's exactness rule; the harness records
byte equality where it holds.
