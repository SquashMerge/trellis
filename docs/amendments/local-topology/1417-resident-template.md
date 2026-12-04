# Amendment (#1417): a resident run is approved by its batch row's template

- **Issue:** [#1417](https://github.com/SquashMerge/trellis/issues/1417)
- **Owner ruling:** existing approvals cover the resident mode, and a driver change needs no re-approval (owner, 2026-12-01, design question 2; recorded on [#1417](https://github.com/SquashMerge/trellis/issues/1417))
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's rulings on #1417 (2026-12-01 design questions 1–8; 2026-12-02 option 2, order replay; 2026-12-02 option 1, admitted-evidence equality) and the supervisor's clarifications within them.
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660)

This also amends the "Approval and trust" rule of [#1420: resident producer servers](1420-resident-producer-servers.md).

A resident run's approval template is its batch row's: the `run_generation` of that row, as
`templateSha256` binds it under D3. The driver entry that the resident mode adds to
`generation.runtime` (`trellis-scip-typescript-driver` and its SHA-256) is written into the batch
descriptor. It is not part of `templateSha256`. The driver ships with Trellis and runs under the
approved trust profile, executable, environment and limits, so a driver change widens no trust and
needs no new approval. The server key of #1420 still covers the driver, because its hash is in
the server's argv.
