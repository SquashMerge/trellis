# Amendment (#1651): a build script that records no output is named in the run record

- **Issue:** [#1651](https://github.com/SquashMerge/trellis/issues/1651)
- **Owner ruling:** keep the driver's whole-package fallback when a build script's output is missing, but make the missing output visible in the run record or status, so it can't recur silently (owner, 2026-12-11, recorded on [#1651](https://github.com/SquashMerge/trellis/issues/1651))
- **Date:** 2026-12-11
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660)

This adds to the **Build inputs** rule of
[#1419: rust-analyzer's resident row runs the released driver](1419-rust-analyzer-resident.md).
It changes nothing else in that rule.

The driver reads each build script's `rerun-if-changed` paths from the output Cargo records
under the server's `CARGO_TARGET_DIR`. Cargo records that output only when the script succeeds.
A script can fail in a server's worktree, which holds only what Trellis captures and retains,
for example because it reads a file Trellis doesn't capture. Its package then has no recorded
paths, and, as for a script that names none, every file of the package is a build input. So an
edit anywhere in that package restarts the server.

**Run record.** An automatic run records, for each rust-analyzer server it leases, the sorted
names of the packages whose build script ran under that server's target directory (a run
directory `<target>/[<triple>/]<profile>/build/<name>-<hash>/` holding `out/` or
`invoked.timestamp`) and none of whose run directories holds Cargo's `output`:

- the checkout root's server, as `buildScriptsWithoutOutput` on the run record;
- a nested Cargo workspace root's resident session (#1636), as `buildScriptsWithoutOutput` on
  that root's entry in `nestedRoots.roots`.

Each field is absent when every build script that ran under that server recorded its output,
and on a nested root that no session served (`cache`, `oneShot` or `inherited`). A server or
session started again after an inputs change or a `reload` replaces its own note. The note is a
report only: it changes neither the fallback nor the run's outcome. If the checkout root's note
cannot be written, the run falls back to the batch command, as a failed transition to `running`
does; if a nested session's server directory cannot be read, that root falls back to its
one-shot run.
