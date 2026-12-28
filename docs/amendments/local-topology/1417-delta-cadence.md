# Amendment (#1417): delta runs get a lower cadence floor

- **Issue:** [#1417](https://github.com/SquashMerge/trellis/issues/1417)
- **Owner ruling:** resident delta runs get lower floors, quiet 2 s and `minIntervalSecs` 5 s (owner, 2026-12-01, design question 3; reading confirmed by the supervisor on 2026-12-02: these are the table's defaults, and the `minIntervalSecs` floor is 5 s)
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's rulings on #1417 (2026-12-01 design questions 1–8; 2026-12-02 option 2, order replay; 2026-12-02 option 1, admitted-evidence equality) and the supervisor's clarifications within them.
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660)

An `[auto.<producer>]` table with `resident = true`, for a producer whose resident row emits delta
batches (today scip-typescript), defaults `quietSecs` to 2 and `minIntervalSecs` to 5, and accepts
`minIntervalSecs` from 5 to 86400. A value written in the file still replaces the default, and a
value out of range is still `invalidConfig` with reason
`producers.toml minIntervalSecs out of range`, never clamped. Every other table keeps the key
table's defaults (60 s and 120 s, the latter from
[#1421](1421-min-interval-default-120.md)) and its 60 s floor. Every rule that waits on these
values is otherwise unchanged.

*Amended by [#2001: after a batch fallback, the times of a run without the server](2001-times-after-batch-fallback.md).*
