# Amendment (#1528): trusted scip-java runs in the real checkout

- **Issue:** [#1528](https://github.com/SquashMerge/trellis/issues/1528), following [#1510](https://github.com/SquashMerge/trellis/issues/1510)
- **Owner ruling:** A: run trusted Java builds in the user's real checkout, which is how scip-java expects to run; don't extend the synthetic worktree (B) and don't leave the limit in place (C) (owner, 2026-12-04, recorded on [#1528](https://github.com/SquashMerge/trellis/issues/1528))
- **Date:** 2026-12-04
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-04 ruling A (trusted Java in the real checkout; build-tool `clean` disclosed, not overridden), with the launcher-eligibility and pre-spawn recheck rulings confirmed in Prime2's source review.
- **Amends:** [T09 — Semantic producer orchestration (#21)](../../local-topology.md#t09--semantic-producer-orchestration-21), [Decision 0017, item 5](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#decision)
- **Supersedes:** item 6 of [Amendment #1510](../0017-conformance-corpus-storage-and-producers/1510-scip-java-0-14-2.md), for the wrapper and build-input supply

#1525 ran a trusted Gradle or Maven build in the controlled worktree, supplied with the
checkout's wrapper and build inputs. Real builds need more: a large private Java/Angular
project's build failed in a `gradle-git-properties` task ("No Git repository found"), because
the worktree has no `.git`, and its code generators read resources that capture doesn't
retain. This amendment replaces the controlled worktree for the trusted scip-java row only.
Every other row, and restricted scip-java, is unchanged.

1. **Where it runs.** A trusted scip-java run gets no `<run>/worktree/`. The producer's
   working directory is the checkout itself, and the plan's `command.cwd` names it. This
   supersedes T09's *Controlled worktree* rule ("the live workspace is never read … the
   indexed workspace is not modified") for this row.
   - `HOME`, `TMPDIR`, `out/` and `logs/` stay in the run directory, and the environment rule
     is unchanged: the Trellis-owned `GRADLE_USER_HOME` and `MAVEN_USER_HOME` (and Maven's
     `JDK_JAVA_OPTIONS`), the resolved JDK as `JAVA_HOME` first on `PATH`, and
     `GRADLE_OPTS=-Dorg.gradle.daemon=false`. Only the verified, installed launcher runs; the
     build is the checkout's wrapper or the declared `gradle` or `mvn`, never a command read
     from config.
   - scip-java gets `--targetroot <run>/tmp/scip-targetroot`, so its own intermediate files stay
     in the run's private `tmp/`, not under the checkout's `build/` or `target/`.
   - **The build cleans first.** Pinned scip-java's default build runs Gradle's `clean`
     (`clean scipPrintDependencies scipCompileAll`, `GradleBuildTool.kt:96`) or Maven's
     `clean verify` (`MavenBuildTool.kt:47–50`). So a trusted Java run runs the build tool's
     `clean` in the checkout: existing build outputs (`build/`, `target/`, a configured
     `buildDir`) are removed and rebuilt, as running scip-java yourself would. Trellis does not
     change those arguments.
   - The build then writes its output where it always does: `build/`, `target/`, `.gradle/` and
     a configured `buildDir`. Trellis itself deletes nothing in the checkout, relies on nothing
     the build leaves there, and writes nothing else in it.
2. **Nothing is supplied.** Amendment #1510 item 6's *The wrapper* supply and *The build
   inputs* (`java.buildInputs`, the search, its bounds and its `generatedConfig` entries) are
   withdrawn: the build reads the checkout. The plan's `generatedConfig` for this row is empty.
   - **The launcher (supervisor ruling, 2026-12-04).** `java.buildLauncher` follows pinned
     scip-java 0.14.2's own rule exactly. Upstream runs the checkout's `gradlew` or `mvnw` iff
     it is a regular file and executable (`Files.isRegularFile(…) && Files.isExecutable(…)`,
     `GradleBuildTool.kt:82` and `MavenBuildTool.kt:25`), and otherwise `gradle` or `mvn`, and
     never checks the wrapper's other files.
     - An executable script names the launcher. Its SHA-256 and its companions' are in the
       setting's `from`, so `planSha256` binds them: Gradle's
       `gradle/wrapper/gradle-wrapper.jar` and `gradle-wrapper.properties`, Maven's
       `.mvn/wrapper/maven-wrapper.properties`, and Maven's optional
       `.mvn/wrapper/maven-wrapper.jar`, listed with a `null` hash when absent.
     - An executable script missing a required companion refuses with
       `producer_config_unresolved`, naming the absent files: the build would run an
       incomplete wrapper.
     - A script that is not executable is not the wrapper. The `gradle` or `mvn` on the declared
       `PATH` runs the build, the setting says so, and the plan resolves, hashes and lists that
       tool in `runtimeExecutables`, as it does when there is no script; without one it is
       `producer_unavailable`.
     - A script that is not a regular file, or a symlink that leaves the checkout, refuses as in
       #1510.
     This supersedes #1510 item 6's rule, which chose the PATH tool whenever a companion was
     absent and made the supplied copy executable.
   - **Rechecked before the producer starts (supervisor ruling, 2026-12-04).** The wrapper and
     its companions are live files that the captured tree does not hold, and `planSha256` is
     compared before the run takes its slot. So just before the producer starts, the run derives
     `java.buildLauncher` again by the same rule and compares it with the approved setting: the
     launcher, the script's and companions' hashes, and an optional companion's absence. When
     the PATH's `gradle` or `mvn` is the launcher, it must still resolve to the approved tool:
     the same canonical path, hash and declared PATH directory, from which the child's `PATH` is
     built. A difference, including a launcher that now refuses, ends the run `producer_failed`
     with `errorCode` `plan_changed: the Java build launcher changed after the plan was
     inspected`, and no producer starts. A change between this pre-spawn recheck and the
     producer's exec is not detected.
3. **Binding: capture before, verify after.** In the same native-reader snapshot that checks
   the head is the run's `sourceRevision`, the run takes the captured tree: every retained
   document, and every retained config and dependency input, by length and SHA-256; an input
   the capture found absent must stay absent. A source or config input the capture admitted
   unread (#576, #581) holds only its placeholder and is not compared.
   - **Before the producer starts**, the checkout must hold that tree. Each bound path is opened
     without following a symlink and without blocking, must be a regular file, and at most its
     retained length plus one byte is read. A difference ends the run `stale_basis` with
     `errorCode` `stale_basis: the checkout differs from the captured revision`, and no build
     runs. This is a checkout the watcher has not caught up with.
   - **After the producer exits**, before the batch is written, the same check runs again. A
     difference ends the run `stale_basis` with `errorCode`
     `stale_basis: the checkout changed during the run`. Nothing is written, submitted or
     published. The daemon's stderr names the first differing path.
   - T09's *Strict basis rule* still applies on top: the head must still be the plan's
     revision when the batch is written, and at publication.
   - The edit makes a new revision, so an automatic run is retried on its next schedule, as for
     any `stale_basis`. A manual run is run again.
   - **Limits.** The comparison is by content, so a build that rewrites a source with the same
     bytes is not stale. An edit that is reverted before the producer exits is not seen. A
     source added during the run is not in the binding: it is `stale_basis` once the daemon has
     captured it, else its unlisted document fails the import (typed, nothing published) and
     the next run takes it.
4. **Project root.** A Trellis run's artifact may name the workspace as its `project_root`, in
   either spelling, as well as its worktree. This supersedes T09's *Limits* sentence on project
   roots for every `trellisRun`; documents are still bound by relative path to the captured
   revision. Store reuse accepts the same spellings.
5. **Build output.** Unchanged from #1510 item 7: unlisted documents under `build/`, `target/` or
   the configured root `buildDir` are dropped before admission and reported as
   `buildOutputOmitted`; any other unlisted document fails the import.
6. **Freshness.** Captured sources and the retained root and nested build manifests stay the
   freshness inputs. Everything else the build reads in the checkout, including `buildSrc/**`,
   the root `gradle/**`, `.mvn/**`, the wrapper, nested settings and properties files,
   resources and code-generator inputs, is live-only: an edit confined to those does not mark
   Java evidence stale or start an automatic re-run, so re-run the producer. This keeps #1510's
   documented limit. Making them freshness inputs would change native capture's retained
   config for every workspace.
7. **The user's own builds.** At most one Trellis run per checkout, as before. The run is bounded
   by its timeout and sampled memory bound, and a cancel or timeout stops its process group, as
   Ctrl-C would stop a build.
   - Gradle guards the project's `.gradle/` caches with cross-process locks. When another
     build holds one, Gradle waits and then fails with "Timeout waiting to lock … It is
     currently in use by another Gradle instance". A scip-java run whose stdout or stderr tail
     shows that text is `producer_failed` with `errorCode` `producer_failed: build_tool_busy`,
     and its failure summary's `reason` is `build_tool_busy`, beside `node_heap_exhausted`. It is
     an ordinary failure for the automatic owner's back-off.
   - Maven takes no project lock. Two concurrent Maven builds writing `target/` can fail each
     other, as two of the user's own builds would; that is an untyped `producer_failed`.
