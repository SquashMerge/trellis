# Amendment (#1387): typed degraded reasons and the open-file limit under notify 9

- **Issue:** [#1387](https://github.com/SquashMerge/trellis/issues/1387)
- **Owner ruling:** land Dependabot's notify 8 → 9 bump after the v0.2.4 tag, with a full dogfood cycle ([#1363](https://github.com/SquashMerge/trellis/pull/1363), owner, 2026-11-30); #1387 asks that `MaxFilesWatch` become a typed, reported condition with the periodic-inventory fallback
- **Date:** 2026-11-30
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [5. Retirement](../../semantic-evidence/decisions/0009-checkout-worker.md#5-retirement)

notify 9's macOS FSEvents backend allows each process a twelfth of its soft
`RLIMIT_NOFILE` in stream roots, and each native watcher uses one. Past that, a
watch fails with notify's `MaxFilesWatch`. At the soft limit of 256 that a
launchd-started parent passes on, that is 21 roots, below the 68-slot budget.

**The daemon raises its soft open-file limit.** At startup the elected daemon
raises its soft `RLIMIT_NOFILE` to 8192, never above the hard limit and never
lowering it, so the 68-slot budget and a producer pickup watch per checkout fit
(682 roots). If the OS refuses, the old limit stays.

**The watch limit is a degraded-mode registration failure.** A checkout whose
watch fails, or whose running watcher reports, `MaxFilesWatch` runs in degraded
mode as before: degraded health and the 60-second periodic full inventory, with
no latency claim. On macOS, FSEvents can refuse a stream before notify's budget
does, which notify reports as `WatchStartFailed`; a registration that fails that
way counts as the same limit.

**The witness says why.** `trellis status` now carries `watcher: {epoch, native,
degraded, degradations, degradedReason}`. `degradedReason` is present only while
the current watcher is degraded, and is the first reason in that epoch:

- `budget`: the 68-slot native-watcher budget is full;
- `watchLimit`: the OS refused a watch at its limit (`MaxFilesWatch`, or an
  FSEvents stream that would not start);
- `registration`: native registration failed for another reason;
- `runtime`: the running watcher reported an error or lost its channel.

Equal readings still mean that watching stayed healthy. A healthy reading has no
`degradedReason`, so the Stage 3 runner's four-field baseline is unchanged; it
never counts a degraded reading as healthy.

**Excluded-subtree walk errors.** notify 9 reports, as error events, the
directories a recursive watch could not watch. An error that names only paths
inside subtrees capture always excludes, by the same test that already filters
events there, loses no captured input. It is dropped and does not degrade the
watcher. Any other error, and `MaxFilesWatch` anywhere, still degrades it.

Unchanged: the 68-slot budget, the reaper, degraded mode's service level and the
Stage 3 gate. A rescan, including one with no path, and a change to the root
were already full-scan triggers ("Overflow or a lost watcher event forces full
scan"). A lost root is still `root_changed`.
