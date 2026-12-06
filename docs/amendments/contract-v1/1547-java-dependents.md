# Amendment (#1547): scip-java's deltas re-aggregate every shard

- **Issue:** [#1547](https://github.com/SquashMerge/trellis/issues/1547), following the [#1544](https://github.com/SquashMerge/trellis/issues/1544) spike
- **Owner ruling:** build the resident Java delta producer in 0.3 under the #1544 conditions, choosing for its dependents either Gradle's recompiled shards with the overrider closure or a full re-aggregate diffed against the previous index, with the choice justified (owner, 2026-12-05; recorded on [#1547](https://github.com/SquashMerge/trellis/issues/1547))
- **Date:** 2026-12-05
- **Ratification:** Ratified by the supervisor on 2026-12-05 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-05 #1547 rulings (build the resident Gradle Java delta producer in 0.3 under #1544's C1–C4; option (b), a per-workspace owner-configured exclusion list; Gradle only), as confirmed in Prime2's source review.
- **Amends:** [Batch admission (#61)](../../semantic-evidence/contract-v1.md#batch-admission-61-amendment-owner-ruling-2026-10-26)

scip-java's javac plugin writes one SCIP shard per source, and an incremental compile rewrites
exactly the shards of the sources it recompiles. But a document's aggregated output also depends
on other documents: scip-java's aggregator adds, to each overridden method's symbol, an
`is_implementation` and `is_reference` relationship naming every overrider, wherever it is
(`ScipAggregator.computeInverseReferences`). Gradle's recompiled set alone missed such changes
on 6 of 29 spike steps (#1544 §4), one with no override edit at all. The "Dependents" paragraph
of [#1416: delta batches and inherited documents](1416-delta-batches.md) is applied to the resident
scip-java driver as follows. It adds to the attestation; it relaxes nothing.

- **The rule (full re-aggregate, diffed).** After each warm build the driver aggregates **every**
  shard of its target root, exactly as a full emission does, and compares each aggregated
  document, by the SHA-256 of its `Document` message, with the same document of its base: the
  full emission that is the delta's base batch. It re-emits every document whose bytes differ
  from the base's, every document a step since the base changed or added (and not deleted since),
  and every base document that is no longer emitted while its source still exists (so it is
  excluded, as a full run gives it). The delta artifact is that aggregate with every other
  document removed, every other field byte for byte.
- **Why this, not the overrider closure.** A re-emitted document's bytes are the full
  aggregate's bytes for the same tree, so the rule adds no dependency analysis of its own: what
  the harness qualifies is that the warm build leaves the shards a clean build leaves. Diffing
  against the base gives #1416's base-relative set directly (a reverted change is inherited
  again). It costs one whole aggregate per step, about 1.5 s on a 3,606-document project
  against about 0.4 s for the closure (#1544 §2), which a later change may take back behind the
  same harness.
- **Generated sources.** The aggregate holds the documents of sources the build generates under
  its output directories. As for every scip-java batch (#1510 item 7), batch writing drops the
  ones the inventory does not hold under `build/`, `target/` or the configured `buildDir`, and
  the run removes them from the re-emitted set; any other re-emitted document outside the
  request fails the use.
- **Escalations** to a full emission: the delta's base is not the driver's last full emission
  (`unknown base`); nothing requested is left to emit (`empty delta`); Gradle fully recompiled a
  compile task (`full recompile of <task>`). An escalated full is the same whole aggregate.
- **Exactness.** A full emission is scip-java's own aggregate of a clean build's shards,
  byte-identical to the scip-java CLI's except where the CLI's own output varies between runs
  (an annotation processor's `@Generated(date = …)` in signature text, which is presentation). A
  re-emitted document is held to the admitted-evidence bar of #1417's exactness rule,
  **relationships included** ([#1545](https://github.com/SquashMerge/trellis/issues/1545)); the
  harness records byte equality where it holds.
