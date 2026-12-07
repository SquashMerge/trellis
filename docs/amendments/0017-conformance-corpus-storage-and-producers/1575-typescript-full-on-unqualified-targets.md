# Amendment (#1575): scip-typescript's resident driver emits in full on an unqualified target

- **Issue:** [#1575](https://github.com/SquashMerge/trellis/issues/1575)
- **Owner ruling:** on a target where the scip-typescript delta driver is not qualified, keep the resident full-emission mode on, rather than falling back to the batch command; only delta mode is gated by qualification (owner, 2026-12-06; recorded on [#1575](https://github.com/SquashMerge/trellis/issues/1575))
- **Date:** 2026-12-06
- **Ratification:** Ratified by the supervisor on 2026-12-06 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-06 ruling on #1575 (keep scip-typescript's resident full-emission mode on unqualified targets; only delta mode is gated by qualification).
- **Amends:** [Decision 0017, item 5](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#decision), and [T02 — Locations and store responsibilities](../../local-topology.md#t02--locations-and-store-responsibilities)

This supersedes the **Unqualified target** rule of
[#1558: a compiled-in driver's delta mode is qualified per target](1558-delta-mode-per-target.md)
for scip-typescript. The rest of #1558 stands: the per-target record, the one lookup, and
scip-java's rule.

scip-typescript's resident driver has two operations: a full emission, which re-emits every
document of the project as `scip-typescript index` does, and a delta. The pin's `deltaMode`
qualifies the delta.

- **Unqualified target, scip-typescript.** A build for a target the record does not name still
  uses scip-typescript's resident row. Every use asks the driver for a full emission, never a
  delta, and the run records `resident: full (not qualified)` in `run.json`'s `resident`, as
  [#1417: what a resident server's directory holds](../local-topology/1417-resident-server-files.md)
  lists it. The emission is admitted as any full batch is. The same holds when the record names
  the target with another driver hash or a result that is not `passed`.
- **Delta admission is unchanged.** A delta batch is admitted only from a build whose pin
  qualifies the delta mode for its target.
- **scip-java is unchanged.** On an unqualified target an automatic run keeps the batch command
  and records `resident: not qualified`
  ([#1547: scip-java's qualified delta mode](1547-java-delta-mode-pin.md)).
- The equality harness also checks the full emission byte for byte against the CLI, and it has
  run on Apple Silicon macOS only. Qualifying another target
  ([#1554](https://github.com/SquashMerge/trellis/issues/1554)) covers both operations there.
