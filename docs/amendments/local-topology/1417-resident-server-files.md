# Amendment (#1417): what a resident server's directory holds

- **Issue:** [#1417](https://github.com/SquashMerge/trellis/issues/1417)
- **Owner ruling:** the #1417 design was approved with its proposed amendments (owner, 2026-12-01; recorded on [#1417](https://github.com/SquashMerge/trellis/issues/1417))
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's rulings on #1417 (2026-12-01 design questions 1–8; 2026-12-02 option 2, order replay; 2026-12-02 option 1, admitted-evidence equality) and the supervisor's clarifications within them.
- **Amends:** [T02 — Locations and store responsibilities](../../local-topology.md#t02--locations-and-store-responsibilities)

This extends the T02 paragraph of [#1420: resident producer servers](1420-resident-producer-servers.md).

Besides `server.json`, the worktree, `home/`, `tmp/` and the server's log, a resident server's
directory `resident/<producer>/<serverId>/` may hold:

- `driver/`: the row's driver, written by Trellis from the copy compiled into it, never from the
  checkout;
- `out/`: per-use artifacts, which the run moves into its own run directory once the use
  completes, so only Trellis writes the run's `out/index.scip` from then on;
- `worktree.json`: the revision the worktree holds, the revision of the driver's last completed
  emission, and the manifest of every file Trellis wrote there.

Only the run that holds the server's lease writes them. A run brings the worktree to its own
captured revision before each use, from Trellis's captured bytes. A failed sync discards the
server, and whether it counts as the server's failure follows
[#1417: scip-typescript deltas replay emission order](../contract-v1/1417-order-replay.md): a
typed run error (`stale_basis` or a busy store) and a supersession end the lease without a
failure; only a genuine start, driver or handoff fault counts as one. A delta run materializes no
`<run>/worktree`.

An automatic run that tried a resident server records how it went in `run.json`'s `resident`:
`resident: delta`, `resident: full (<reason>)` (`first use`, `not qualified`, `reconciliation`,
`inputs changed`, `no base`, `base identity`, `base components`, or `escalated: <reason>` when the
driver escalated a delta), or the reason it fell back to the batch command, such as
`resident: backoff`, `resident: start failed (…)` or `resident: failed (…)`. A checkout whose
scip-typescript project has references records `resident: project references unsupported` and
runs the batch command (owner ruling 6). The field is `null` for a run that never tried one.
