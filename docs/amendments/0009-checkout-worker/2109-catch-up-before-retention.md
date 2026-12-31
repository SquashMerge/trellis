# Amendment (#2109): the catch-up goes before retention

- **Issue:** [#2109](https://github.com/SquashMerge/trellis/issues/2109)
- **Owner ruling:** "yes catching up should be highest priority" to this text (owner, 2026-12-31)
- **Date:** 2026-12-31
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [Native completion and bounded derived semantic units (#620)](../../semantic-evidence/decisions/0009-checkout-worker.md#amendment-native-completion-and-bounded-derived-semantic-units-620), [T03](../../local-topology.md#t03--use-locks-daemon-ownership-and-reads)

**What goes wrong today.** After an edit, a short semantic catch-up brings the type checker's
evidence to the new revision. Until it finishes, the changed files and those that depend on them
are `catchingUp`, and the other files show evidence from an older revision. Evidence is usually
fresh only after the type checker has run again. #620 calls the catch-up "lowest-priority" but
doesn't say how it ranks against retention, which deletes old revisions. The worker ran retention
first. While old revisions were due, the catch-up hardly moved: in a test on a project with 3,600
files, none of 10 catch-ups finished before the next producer run replaced it, after up to 110 s.

**The rule.** The catch-up stays below accepted requests and watcher work, and goes before
retention. Retention only frees space; the catch-up decides how long files stay `catchingUp` after
an edit. Retention runs when the catch-up has nothing to do, is waiting to try again, or has failed.

**What retention can rely on.** Once it has been due for 10 minutes without making progress, it
gets one unit between two units of the catch-up, even if catch-ups keep following one another.
That unit still gives way to accepted requests, to edits and to a waiting publication, like every
retention unit. The hourly removal of unused indexes runs after a retention unit, so it waits in
the same way.

**What this doesn't promise.** One unit in 10 minutes keeps retention from standing still, but it
doesn't keep up with steady work. If edits keep arriving before each catch-up finishes, the index
can grow until they pause. Nothing is lost: what is due stays due, and retention continues where it
stopped.

**What stays.** What retention deletes and when it becomes due, its bounded units, and the order of
requests and watcher work.
