# Amendment (#1419): a resident driver may acknowledge a cancel

- **Issue:** [#1419](https://github.com/SquashMerge/trellis/issues/1419)
- **Owner ruling:** the #1419 design was approved with recommendations Q1–Q10: closed SCIP deltas from a resident driver, released per target and pinned per target, under the producer ID `rust-analyzer`, covered by the existing trusted approvals, with the conservative body-only dependents rule, kept build data, a restart on an inputs change, #1417's cadence floors with an in-band cancel, and a byte-identical harness; the driver is built from the crates.io `ra_ap_*` crates that match the pin and carries the `StaticIndex::compute_only` patch (owner, 2026-12-02; recorded on [#1419](https://github.com/SquashMerge/trellis/issues/1419))
- **Date:** 2026-12-02
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1419 rulings (2026-12-02/03: the resident rust-analyzer driver, its release and pin flow) and Decision 0017 Amendment 8 as amended by #1498, as confirmed in review.
- **Amends:** [T09 — Semantic producer orchestration (#21)](../../local-topology.md#t09--semantic-producer-orchestration-21)

This amends the "Run cancelled mid-use" rule of [#1420: resident producer servers](1420-resident-producer-servers.md),
and the "Kept" rule of [#1417: scip-typescript deltas replay emission order](../contract-v1/1417-order-replay.md)
for that case.

For a row whose protocol has `cancel` (today rust-analyzer's), a run cancelled while it waits for
the reply first sends `{"v": 1, "op": "cancel", "id": <request>}`. The driver stops the request
and answers `cancelled`, naming the revision it is at, or `null` when it holds no emission.
- **Acknowledged within 2 s:** the server is kept, and the use is not a failure. The run writes
  the server's `worktree.json` at its revision, with the driver's revision as the last
  emission's when they are the same, so the next use asks for a delta from it, or for a full
  emission otherwise.
- **Cancelled before the request was sent:** the server is kept only when the use's sync left
  the worktree as `worktree.json` records it. A sync that changed it, which the driver never
  heard of, discards the server, not as a failure.
- **Otherwise** (no answer within 2 s, or the request already answered with an emission): the
  server is stopped as before, not as a failure.
