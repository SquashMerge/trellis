# Amendment (#1419): a resident server takes and keeps the build data

- **Issue:** [#1419](https://github.com/SquashMerge/trellis/issues/1419)
- **Owner ruling:** the #1419 design was approved with recommendations Q1–Q10: closed SCIP deltas from a resident driver, released per target and pinned per target, under the producer ID `rust-analyzer`, covered by the existing trusted approvals, with the conservative body-only dependents rule, kept build data, a restart on an inputs change, #1417's cadence floors with an in-band cancel, and a byte-identical harness; the driver is built from the crates.io `ra_ap_*` crates that match the pin and carries the `StaticIndex::compute_only` patch (owner, 2026-12-02; recorded on [#1419](https://github.com/SquashMerge/trellis/issues/1419))
- **Date:** 2026-12-02
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1419 rulings (2026-12-02/03: the resident rust-analyzer driver, its release and pin flow) and Decision 0017 Amendment 8 as amended by #1498, as confirmed in review.
- **Amends:** [T02 — Locations and store responsibilities](../../local-topology.md#t02--locations-and-store-responsibilities)

This extends [#1414: rust-analyzer keeps its build data between runs](1414-rust-analyzer-build-data.md)
to resident servers.

A resident server of a producer that keeps build data takes the kept directory for its key, as
its `<server>/target`, when it starts, under #1414's take rule: a fault leaves it cold. It keeps
that directory again under the same key, under #1414's keep rule, only at a clean stop: a stop
that is not a failure (an idle stop, a stop asked for, such as `resident = false`, an inputs
change or a cancel, or the runtime closing), with the server's group proven `empty`. The keep
happens before the server's directory is removed and before a waiting acquisition starts the
next server. While a server holds the directory, a batch run of the same producer starts cold.
