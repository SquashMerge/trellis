# Amendment (#1547): scip-java's qualified delta mode

- **Issue:** [#1547](https://github.com/SquashMerge/trellis/issues/1547)
- **Owner ruling:** build the resident Java delta producer in 0.3, its deltas held to admitted-evidence equality including relationships and checked by a qualification harness like #1419's and #1508's (owner, 2026-12-05; recorded on [#1547](https://github.com/SquashMerge/trellis/issues/1547))
- **Date:** 2026-12-05
- **Ratification:** Ratified by the supervisor on 2026-12-05 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-05 #1547 rulings (build the resident Gradle Java delta producer in 0.3 under #1544's C1–C4; option (b), a per-workspace owner-configured exclusion list; Gradle only), as confirmed in Prime2's source review.
- **Amends:** [Decision 0017, item 5](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#decision), and the closed hardware profile shape of [Amendment 2](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-2-2026-10-23-hardware-profile-shape-check)

This extends [#1417: a pin records its qualified delta mode](1417-delta-mode-pin.md) to scip-java.
scip-java is upstream's release launcher, which Trellis does not build, so the delta mode binds
what Trellis adds to it and the launcher it was qualified with.

scip-java's `semanticProducers[]` entry may record a `deltaMode`:
`{driverSha256, launcherSha256, qualification: {harnessVersion, recordedOn, corpora, steps,
result}}`.

*Superseded in part by [#1558](1558-delta-mode-per-target.md): `driverSha256` is recorded per target.*

- `driverSha256` is the resident driver as build.rs hashes it: `src/producer/java_driver.rs` and
  its Gradle init script `src/producer/drivers/scip-java-resident-init.gradle`, each as its path,
  a NUL, its length and its bytes.
- `launcherSha256` is the launcher it was qualified with, and must be the pin's
  `executableHash`: the Gradle and javac plugins the init script applies, and the aggregator, come
  from it.
- **Qualified.** A Trellis build uses scip-java's resident row only when `driverSha256` is the
  driver compiled into it, `launcherSha256` is the pin's executable hash and `result` is `passed`;
  otherwise an automatic run keeps the batch command and records `resident: not qualified`. A
  unit test fails when `driverSha256` differs from the checked-in driver, so a driver change
  ships only with a new harness record. A re-pin re-qualifies it.
- **Not pinned.** The JDK and Gradle are the checkout's (the plan's `java.toolchain` and
  `java.buildLauncher`); they are in the server's key, and the harness records the ones it ran.
- **Harness.** `tools/resident-java/harness.py` runs the driver as Trellis does, in a scratch
  clone of each corpus with a scratch `HOME` and Gradle user home, and the scip-java CLI
  (`index --build-tool Gradle`) on a second clone after every step. It checks: the driver's first
  full emission equals the CLI's, byte for byte; on every step, the index admission would
  publish equals a fresh CLI run on the edited tree under admitted evidence **including every
  relationship** ([#1545](https://github.com/SquashMerge/trellis/issues/1545)), over every
  document, a missing or extra one failing, with byte equality recorded. A delta is composed as
  admission composes it ([#1416](../contract-v1/1416-delta-batches.md)): its artifact's documents,
  then every document of the **last full** emission that it neither re-emits nor lost to a
  deletion since that full; nothing of an earlier delta carries over. Documents under build
  output directories, which batch writing drops, are compared but not required to match. A run
  that skips the oracle on any step is never `passed`. Corpora: `tests/fixtures/producers/java-gradle` with the
  `tests/fixtures/resident-java/probe` overlay, and any local Gradle corpus.

The closed shape check of Amendment 2 accepts this form for scip-java: `driverSha256` and
`launcherSha256` 64 lowercase hex, and `qualification` as #1417 records it.
