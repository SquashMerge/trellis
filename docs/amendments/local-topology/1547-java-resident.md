# Amendment (#1547): scip-java's resident row keeps a warm Gradle build in the checkout

- **Issue:** [#1547](https://github.com/SquashMerge/trellis/issues/1547), following the [#1544](https://github.com/SquashMerge/trellis/issues/1544) spike
- **Owner ruling:** build the resident Java delta producer in 0.3, Gradle only; for a project whose build changes a compile input on every run, option (b): a per-workspace, owner-configured list of Gradle tasks to exclude from warm builds, and Trellis never invents an exclusion (owner, 2026-12-05; recorded on [#1547](https://github.com/SquashMerge/trellis/issues/1547))
- **Date:** 2026-12-05
- **Ratification:** Ratified by the supervisor on 2026-12-05 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-05 #1547 rulings (build the resident Gradle Java delta producer in 0.3 under #1544's C1–C4; option (b), a per-workspace owner-configured exclusion list; Gradle only), as confirmed in Prime2's source review.
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660), [T09 — Semantic producer orchestration (#21)](../../local-topology.md#t09--semantic-producer-orchestration-21), [T02 — Locations and store responsibilities](../../local-topology.md#t02--locations-and-store-responsibilities)

This extends [#1420: resident producer servers](1420-resident-producer-servers.md) and
[#1528: trusted scip-java runs in the real checkout](1528-trusted-java-in-checkout.md) to a
resident scip-java server. Its dependents rule is
[#1547: scip-java's deltas re-aggregate every shard](../contract-v1/1547-java-dependents.md), and
its pin is [#1547: scip-java's qualified delta mode](../0017-conformance-corpus-storage-and-producers/1547-java-delta-mode-pin.md).

1. **The row.** scip-java has a resident row for a **trusted Gradle build only**. A restricted
   run records `resident: unsupported (restricted profile)` and a Maven or `lsif-java.json` build
   records `resident: unsupported (not a Gradle build)`; both run the batch command. Without a
   delta mode that qualifies the running Trellis's driver, a run records `resident: not qualified`
   and runs the batch command. A resident run is approved by the batch row's template
   ([#1417](1417-resident-template.md)); the driver entry `trellis-scip-java-driver` is in
   `generation.runtime`, not in `templateSha256`.
2. **The driver.** The server runs Trellis itself, `trellis resident-java-driver` (a hidden
   subcommand), with the driver hash, the verified scip-java launcher, the build launcher the
   plan approved (`java.buildLauncher`: the checkout's `gradlew`, or `gradle` on the declared
   `PATH`), the server directory, and each excluded task. All are in its argv, so a change of any
   of them, of the JDK (`JAVA_HOME`) or of the driver starts a new server (#1420 server key). The
   driver opens no Trellis state, lock or socket; its ready line names the driver hash it was
   built with, which must be the daemon's, and the launcher's version text, which must be the pin's.
3. **In the checkout.** The server's working directory is the checkout, as a trusted scip-java
   batch run's is (#1528). It has no `worktree/`, and nothing is written in the checkout by
   Trellis; Gradle writes `build/` and `.gradle/` as the batch build does.
   - **Before each use** the run binds the captured tree (#1528 item 3) and the checkout must hold
     it, and the build launcher is rechecked (#1528 item 2). A difference ends the run with the
     same typed error as a batch run, before any request is sent; the server is kept as it was.
   - **After the reply** the checkout must still hold the tree. Otherwise the emission is dropped,
     the run ends `stale_basis: the checkout changed during the run`, and the server is kept with
     no emission, so its next use is a full one.
   - `worktree.json`'s `documents` come from the captured inventory, so a step's changed, added
     and deleted documents are as for a worktree; its `inputs` hold, by SHA-256, the captured
     config and dependency inputs and the **live Gradle build logic** the capture does not retain
     (#1528 item 6's live-only set: everything under the root `buildSrc/` and `gradle/`, the root
     `gradlew`, and every `settings.gradle(.kts)`, `gradle.properties`, `*.gradle` and
     `*.gradle.kts`), found by one walk that enters no hidden directory, `node_modules`, `build`
     or `target` and follows no symlink, bounded at 500,000 entries, 4,096 files and 64 MiB read
     (past a bound live build logic is not tracked, a documented limit).
4. **Reload.** When `inputs` differ from the server's, the run stops it (`stopped: inputs
   changed`, not a failure) and starts a new one, whose first use is `resident: full (inputs
   changed)`: a new Gradle daemon for the new build logic, and a full build that writes the
   aggregator's `dependencies.txt` again. A dependency that changes without any build-logic file
   changing (a dynamic or snapshot version) is a documented limit, corrected by the #1416
   reconciliation full.
5. **The Gradle daemon (amends T09's `GRADLE_OPTS=-Dorg.gradle.daemon=false` for this row).** A
   resident scip-java server's builds run on a warm Gradle daemon; its command has no
   `GRADLE_OPTS`. Every build passes `-Dorg.gradle.daemon.registry.base=<server>/gradle/daemon`,
   so only that server's builds reach its daemons, while the Trellis-owned `GRADLE_USER_HOME`
   stays shared. Gradle starts a daemon in a session of its own (measured on Gradle 9.9.3, with
   or without native integration), so the server's process group does not hold it, and the
   driver owns it instead:
   - the driver enrolls each daemon by PID and start time as soon as it exists: from the
     server's own registry, where a starting daemon writes `daemon-<pid>.out.log`, looked at by
     the memory sampler every 500 ms during a build and again by every stop. It signals an
     enrolled PID only while its start time still matches;
   - **stop:** at end of input, and on `SIGTERM`, `SIGHUP` or `SIGINT` (the owner's group stop),
     the driver kills the build in flight (its own child, which it reaps only while holding the
     same lock, so a reaped PID is never signalled), sends its live daemons
     `SIGTERM`, then `SIGKILL` after 1.5 s, and exits;
   - **memory:** every 500 ms the driver adds its daemons' resident sets to its own group's and
     holds the sum to the approval's memory limit (passed as `--memory-bytes`, so it is in the
     server key). A breach stops the daemons and exits the driver with status 3 and
     `limit_exceeded: producer memory` on stderr, an unrequested exit the owner counts as the
     server's failure. The owner's own sampling, and `producer status`'s `rssBytes`, still see the
     group only;
   - **backstop:** each build passes `-Dorg.gradle.daemon.idletimeout=900000`, so a daemon whose
     driver was killed before it could stop it (a `SIGKILL`, a daemon crash) exits by itself
     after 15 minutes unused. Crash recovery (#1420) never probes it.
   Batch runs keep `-Dorg.gradle.daemon=false`.
6. **Builds.** A build's and an aggregate's output stream through the driver into
   `gradle/build.log` and `gradle/aggregate.log`, each within T09's per-stream log bound (the rest
   is counted, not written), and are read only as they stream: Gradle's full-recompilation
   decision, its lock timeout, its `FAILED` lines and the last 20 lines. Each use's readers are
   stopped and joined before the next use, even when a descendant keeps a stream open (they wait
   at most 2 s after the child exits). An aggregate larger than T09's artifact bound is answered
   `limitExceeded` before any of it is read: the run ends `limit_exceeded: producer artifact bytes`
   with no batch fallback, and the server is kept with no emission. Every build passes the
   driver's init script (scip-java 0.14.2's own, with incremental compilation turned back on and
   the per-run timestamp argument removed; its Gradle and javac plugin jars are read from the
   verified launcher), `--no-build-cache --no-configuration-cache --console=plain --info`, and
   `-x <task>` for each excluded task.
   - **A full** is `clean scipPrintDependencies scipCompileAll` into an emptied target root,
     then `scip-java aggregate` of the whole target root. Fulls run at a server's first use, after
     a reload, when the run asks for one (the #1416 reconciliation) and after a use that left no
     emission.
   - **A delta** is `scipCompileAll` on the warm build, then the same aggregate. Gradle's own
     full-recompilation decision (`--info`) makes the use a full emission, recorded as `resident:
     full (escalated: full recompile of <task>)`.
   - The target root `<server>/targetroot/` persists for the server's life. Shards whose source
     is no longer a file in the checkout are removed before each aggregate.
7. **A failed build** (a compile error, or another build holding the checkout's Gradle locks)
   is answered `buildFailed`, with the build's last lines. The run ends `producer_failed` with
   `errorCode` `producer_failed: build_failed` or `producer_failed: build_tool_busy`, its failure
   summary built from those lines as a batch run's is from its output, and its `reason`
   `build_tool_busy` whenever the code says so (#1528), even when the lock line has left the
   tail. There is no batch fallback, since the batch command would run the same build. The
   server is kept, warm, with no emission; it is not the server's failure, so it adds nothing to
   the server's back-off (the run's own D8 back-off applies as to any failed run).
8. **Cancel.** The driver answers an in-band cancel (#1419 A2): it interrupts the build
   (`SIGINT` to the Gradle client, which cancels the build in its daemon, then `SIGKILL` after
   1.2 s) and answers `cancelled` with no revision. The server is kept, with no emission.
9. **The exclusion list (owner ruling (b)).** `[auto.scip-java]` in `.trellis/producers.toml`
   accepts `residentExcludeTasks`: an array of at most 16 distinct Gradle task names or paths,
   each 1–128 bytes, an optional leading `:` and `:`-separated non-empty segments with no
   whitespace or control character, none of `/ \ < > " ? * |`, no segment starting or ending
   with `.`, and no leading `-`. It is accepted only in a table with `resident = true`. A key
   elsewhere makes the file `invalidConfig` with reason
   `producers.toml residentExcludeTasks unsupported`, and a bad value with
   `producers.toml residentExcludeTasks invalid`; nothing is clamped. A trusted Gradle plan lists
   the setting `java.residentExcludeTasks` (`project`, from `.trellis/producers.toml` and its
   hash; `default` `[]` otherwise), so it is in `planSha256` and the settings digest: a base built
   under another list is not a delta's base (`resident: full (base identity)`). The batch command
   ignores it. The driver applies it to every build of the server, fulls included. Trellis never
   adds an exclusion of its own.
10. **T02.** A resident scip-java server's directory also holds `targetroot/` and `gradle/` (the
    init script, the two plugin jars, the daemon registry and the last build's log), written by
    its driver; it holds no `driver/` file and no `worktree/`. They are removed with the server's
    directory.
11. **Cadence.** Its automatic runs get the resident delta floors of
    [#1417: delta runs get a lower cadence floor](1417-delta-cadence.md).
