# Amendment (#1906): peak footprint for memory, and the rollback journal in the publication peak

- **Issue:** [#1906](https://github.com/SquashMerge/trellis/issues/1906)
- **Owner ruling:** on the macOS reference host the worker-memory criterion is the daemon's lifetime peak physical footprint, and `ru_maxrss` stays recorded as information ([2026-10-31](https://github.com/SquashMerge/trellis/issues/61#issuecomment-6543241975)). The publication peak also counts SQLite's rollback journal; its limit stays at 2× steady, and `sqlitePeakMethodReviewed` covers the method with the journal ([2026-12-24](https://github.com/SquashMerge/trellis/issues/1906#issuecomment-8053821479)).
- **Date:** 2026-10-31
- **Ratification:** Ratified by the owner on 2026-12-24.
- **Amends:** [Resources](../../semantic-evidence/performance-gate-method.md#resources), [Qualification](../../semantic-evidence/performance-gate-method.md#qualification), [Report schema](../../semantic-evidence/performance-gate-method.md#report-schema)

**Worker memory.** The `rss` criterion reads `rss.workerPeakFootprintBytes`: the daemon's
`ri_lifetime_max_phys_footprint` from `proc_pid_rusage`, read until the process is reaped.
Like `ru_maxrss`, it covers setup, post-run validation and shutdown. `rss.workerMaxRssBytes`
stays in the report and decides nothing. Without a footprint, as on Linux, the criterion is
`notMeasured`; `ru_maxrss` never stands in for it. The limits do not change.

**Publication peak.** `storage.peak.total` counts `index.db-journal` beside the database, WAL
and SHM. The index publishes through SQLite's rollback journal. The three files that
`publicationPeakIncludes` names leave out the journal, which exists only while a publication
runs. The policy file is unchanged. The steady size counts a leftover journal too, but SQLite
removes it when a publication ends, so in practice only the peak grows and the criterion gets
stricter.

The owner's ruling of [2026-10-28](https://github.com/SquashMerge/trellis/pull/405#issuecomment-6484495019)
set `sqlitePeakMethodReviewed` to true for a method that samples `index.db`, `-wal`, `-shm` and the
stage directories. Ratifying this amendment covers that flag for the method with the journal.

`storage.peak.withStagedFiles` records the highest sampled sum of these files and the stage
directories, for #1551's record; no criterion reads it. It is a lower bound: the native spool
is unlinked right after it is opened, so the sampler can't see it.

**What the sampler can miss.** SQLite removes the journal at commit. A publication shorter than the
50 ms between two samples can go unseen, so `storage.peak.total` is a lower bound too. For
information, `storage.peak.journal` records the largest journal that a sample saw (0 if none did),
and `storage.peak.samples` the number of samples.

**Environment.** The measured processes get no `TRELLIS_SEARCH_*` variable, so a search model
set in the caller's shell can't add to the daemon's memory. `campaign.trellisEnvironment` lists
the names of the `TRELLIS_*` variables they do see.
