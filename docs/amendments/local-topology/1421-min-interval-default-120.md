# Amendment (#1421): minIntervalSecs defaults to 120 s

- **Issue:** [#1421](https://github.com/SquashMerge/trellis/issues/1421)
- **Owner ruling:** lower the default `minIntervalSecs` of automatic producer re-runs from 600 s to 120 s; the allowed range stays 60 to 86400 ([#1421](https://github.com/SquashMerge/trellis/issues/1421), owner, 2026-11-29)
- **Date:** 2026-11-29
- **Ratification:** Ratified by the supervisor on 2026-11-29 under the owner's amendment-ratification delegation (2026-11-08); it matches the owner ruling on #1421 (2026-11-29).
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660)

An `[auto.<producer>]` table in `.trellis/producers.toml` that sets no `minIntervalSecs`
now gets 120 s, not 600 s. The key, its type, its 60 to 86400 bound and its typed
`invalidConfig` refusal are unchanged, and a value written in the file still replaces the
default. This supersedes the 600 in the key table and the "10 min by default" of
**Debounce and rate**; both now say 120 s.

Every rule that waits on `minIntervalSecs` is otherwise unchanged: the debounce and rate
rule, the later of the next quiet period and `minIntervalSecs` after a superseded start
(D5), the failure back-off (D8) and its restore after a restart. With the default, one
edit during a run therefore delays fresh evidence by at most about 2 minutes instead of
10. The battery and load gates still hold a start back on a busy or unplugged machine.
