# Amendment (#2092): a new run after an undone edit

- **Issue:** [#2092](https://github.com/SquashMerge/trellis/issues/2092)
- **Owner ruling:** none yet for this text. It serves the owner's "let's do our best to keep the stale window as short as possible" (owner, 2026-12-30)
- **Date:** 2026-12-30
- **Ratification:** proposed, needs the owner's approval
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660)

**What goes wrong today.** You edit a file while an automatic run of producer P is being imported,
and then undo the edit. The import ends `stale_basis: head revision changed`, which counts as a
failure at the revision the run started from. After the undo, the checkout is at that revision
again. So P stays `failed`, and its evidence stays out of date, until the next edit or a manual
import.

**The rule.** An automatic run that ends `stale_basis: head revision changed` is not a failure for
the scheduler, because D8 waits for the head to change, and it has. P's next run waits as after a
superseded run: for the quiet period, counted from the end of that run if the checkout is back at
its revision, and for `minIntervalSecs` since the last start. Then it can also start at the
revision the ended run started from. The same holds after a restart. The ended run doesn't make P
`failed`; an earlier failure at another revision still counts there, as after a superseded run.

**What stays.** The run's own record keeps its outcome `stale_basis` and its error code, and nothing
of it is published. Every other `stale_basis`, such as a checkout that changed during the run while
the head did not, is still a failure.
