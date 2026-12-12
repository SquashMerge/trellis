# Amendment (#1651): a build script that records no output is named in the run record

- **Issue:** [#1651](https://github.com/SquashMerge/trellis/issues/1651)
- **Owner ruling:** keep the driver's whole-package fallback when a build script's output is missing, but make the missing output visible in the run record or status, so it can't recur silently (owner, 2026-12-11, recorded on [#1651](https://github.com/SquashMerge/trellis/issues/1651))
- **Date:** 2026-12-11
- **Ratification:** Ratified by the supervisor on 2026-12-11 and re-ratified on 2026-12-12 under the owner's amendment-ratification delegation (2026-11-08). It is an additive run-record diagnostic within the owner-directed #1651 fix and changes no existing rule. The re-ratification covers the nested-session and bounded-scan text, including the supervisor's T00 ruling that the scan is not atomic against concurrent same-user changes. Text cleared by Prime at 1aec6fb8 (PR #1652)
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

**Run record.** An automatic run records, for each rust-analyzer server it leases to emit, the
sorted names of the packages whose build script ran under that server's target directory and none
of whose run directories holds Cargo's `output`. A run directory is
`<target>/[<triple>/]<profile>/build/<name>-<hash>/`, holding `out/` or `invoked.timestamp`.

- **The checkout root's server**, leased for a full or delta emission: `buildScriptsWithoutOutput`
  on the run record.
- **A nested Cargo workspace root's resident session (#1636)** that served the root's emission
  (`via: "session"`): `buildScriptsWithoutOutput` on that root's entry in `nestedRoots.roots`.

**What isn't recorded.** A lease that only probes is not one of these. On a nested-only step,
the checkout root's server is asked only whether the step changes its build inputs, and that
leaves no run-level note. Each field is absent when the scan completed and every build script
that ran under that server recorded its output. It is also absent on a nested root no session
served: `cache`, `oneShot` (including a session that failed, or whose restart was refused,
before the root fell back to its one-shot run), `inherited`, or `failed`.

**A bounded scan.** Build scripts are the repository's code and may write anything under a
server's target directory. The scan never follows a symbolic link it observes: a linked
directory is not descended, and a linked `output` is not one. It reads at most 100,000 directory
entries and names at most 256 packages, and stays within those bounds. A target or `build`
directory that does not exist is empty. When a directory cannot be read, the target is not a
real directory, or the scan would pass either bound, the scan is incomplete. The note is then
withheld, and the same record carries `buildScriptsScan: "incomplete"` instead: on the run
record for the checkout root's server, and on a nested root's entry for its session. An
incomplete scan is never read as "every build script recorded its output". A demoted or
fallen-back nested root carries neither field. The scan is not atomic against concurrent changes
to the target tree: a tree that changes while it runs can only make this diagnostic inaccurate
or incomplete, never index data. Concurrent hostile changes by a same-user process, such as a
build script still running, are outside [T00](../../local-topology.md#t00--threat-model).

**Restarts.** A server or session started again after an inputs change or a `reload` replaces its
own note.

**The note is a report only.** It changes neither the fallback nor the run's outcome.

**If recording fails.** If the checkout root's note cannot be written, the run falls back to the
batch command, as a failed transition to `running` does. If a nested session's server directory
cannot be read, that root falls back to its one-shot run.
