# Amendment (#1416): delta runs

- **Issue:** [#1416](https://github.com/SquashMerge/trellis/issues/1416)
- **Owner ruling:** delta runs keep the strict basis rule, need their base still selected, never move the #632 hold off the base, and are reconciled by a periodic full run scheduled when idle (owner, 2026-11-30; recorded on [#1416](https://github.com/SquashMerge/trellis/issues/1416))
- **Date:** 2026-11-30
- **Ratification:** Ratified by the owner on 2026-11-30.
- **Amends:** [T09 — Semantic producer orchestration (#21)](../../local-topology.md#t09--semantic-producer-orchestration-21), [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660), [T06 — Rebuild and cleanup](../../local-topology.md#t06--rebuild-and-cleanup)

These are the orchestration rules for a [delta batch](../contract-v1/1416-delta-batches.md). The
resident server that emits deltas, with its worktree, lifecycle and bounds, is specified by the
[#1420](https://github.com/SquashMerge/trellis/issues/1420) amendment. A delta is the output of one
ordinary automatic run, so every run rule there and here applies to it.

- **Strict basis.** A delta is bound to its `sourceRevision` like any generated batch. When the
  import worker rechecks the head, and on every retry, the delta's base must also still be the
  base of the producer's selection. Otherwise the request is terminal
  `stale_basis: base batch changed`. The #650 recovery exception does not extend to deltas.
- **Due (D4).** For a selection with a delta, "P's selected raw batch was captured at native
  revision C" reads the delta's `sourceRevision`.
- **Reconciliation.** P is also due a **full** run, an automatic run that emits a full batch,
  when either of these holds:
  - 50 deltas have published on P's current base;
  - 24 hours have passed since the base run ended (its run record, which the #632 hold keeps).

  These values are fixed; there is no configuration key. The full run is scheduled like any due
  run: after the quiet period, with no pending FIFO or watcher intent, after `minIntervalSecs`,
  and subject to the load and battery gates. Until it publishes, deltas on the current base are
  still admitted. Its publication becomes the new base and clears this condition. A failed,
  superseded or preempted full run follows D5, D6 and D8 unchanged.
- **Retention (#632) and GC.** This amends the phase-end hold and **Upgrade semantic
  recovery (#632)** in T06. A delta run never replaces the producer's #632 hold. The hold
  stays on the base full run. Upgrade recovery re-imports the base only, and the producer is due
  after it. A delta run's input directory is kept only until its import request is terminal,
  like other generated inputs. A revision whose selection names a delta also selects its base,
  so GC keeps both raw batches.
