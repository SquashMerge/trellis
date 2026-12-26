# #61 combined native + semantic-import gate: ratified method

Status: ratified method for the runner `tools/verify-61-combined-gate.py`. The
runner never produces authoritative acceptance: reports always carry
`authoritativeAcceptance: false` and `issue11: "open"`. Thresholds are read from
`benchmark-policy-v1.json` and `cohorts-v1.json`; this document restates none of
them as constants.

> **Summary (not part of the contract).** Defines how Trellis measures cold end-to-end indexing and semantic-import speed across fixed test cohorts.
> - Each run starts from a clean Trellis cache and reads pass/fail limits from `benchmark-policy-v1.json` and `cohorts-v1.json`.
> - Reports from this runner never grant final release acceptance on their own.
> The rules below win.

**Contents**
- [What is measured](#what-is-measured)
- [Cold means virgin Trellis state](#cold-means-virgin-trellis-state)
- [Header probe](#header-probe)
- [Artifacts](#artifacts)
- [Campaign](#campaign)
- [Resources](#resources)
- [Qualification](#qualification)
- [Report schema](#report-schema)
- [Commands](#commands)

## What is measured

One contiguous interval per repetition, from the moment the full native
`trellis index --workspace W` request is issued to the final successful return of
`trellis semantic import --workspace W --batch <descriptor> --batch-sha256 <sha>`.
It includes native capture and indexing, semantic admission, decode, join, import,
SQLite publication and FIFO waits. `interval = t2.end - (t1.end - t1.duration)`
from monotonic clocks; only #90 `command()` bookkeeping (output read-back and observation
records, milliseconds) runs between the two commands, inside the interval, so it
only lengthens it; component times are never summed.

Excluded and recorded separately: cohort generation, artifact generation, the
header probe, batch preparation, daemon start, post-run validation and daemon stop.
Producer generation time is excluded.

## Cold means virgin Trellis state

Each repetition uses a fresh HOME/XDG, workspace, daemon and derived index. OS and
SSD caches are not purged; preparation and the header probe warm the page cache.
No OS-cold claim is made.

## Header probe

The descriptor binds the captured revision, source set and manifest hash, which
are functions of the binary, the canonical workspace path and the workspace bytes.
Per repetition the runner creates the workspace at its final path, starts a daemon
in a scratch `probe-home`, runs `trellis index`, reads the header and source
inventory from that index, stops the daemon and deletes `probe-home`, then writes
the batch into `W/.trellis-semantic-batch/`. The native capture skips hidden
directories, so the batch cannot change the revision. After the timed run the
runner asserts the published revision's source revision, source set, root and
manifest hash equal the probe's; a mismatch is a fault.

## Artifacts

Synthetic: `trellis-synthetic-scip` (profile `trellis-synthetic-scip-v1`,
`generatorSource` identity, trust origin `syntheticProfile`), one binary SCIP
artifact per language, four artifacts in one batch, every document covered. Artifact
hashes must equal `performance-gate-preparation.json`. No real-producer
qualification is claimed.

## Campaign

Three fixed repetitions for each of small, medium and large, in that order, with
no warmup, replacement or extra sample. Every original attempt is retained.

- A fault (source or cohort mismatch, hash mismatch, native-only or mixed result,
  missing coverage, request or pin disagreement, floor miss, preflight failure)
  stops the campaign as `unqualified`; the remaining repetitions are
  `notAttempted`. No re-run happens under the same campaign directory.
- A threshold miss on qualified data is `failed`, does not stop the campaign and
  leaves #11 open.
- The campaign directory must be absolute, nonexistent and, outside `--smoke`, not
  under `/tmp`, `/private/tmp` or `/var/folders`.

## Resources

- Worker memory: the peak physical footprint of the daemon process
  (`proc_pid_rusage`, macOS only). `os.wait4` `ru_maxrss` (bytes on Darwin, KiB times
  1024 on Linux) is recorded as information. Both are the daemon's lifetime high-water
  including setup and post-run validation, a conservative upper bound. CLI RSS
  is recorded separately.

  *Amended by [#1906: peak footprint for memory, and the rollback journal in the publication peak](../amendments/performance-gate-method/1906-footprint-and-journal.md).*

- SQLite peak: a sampler stats `index.db`, `-journal`, `-wal`, `-shm` and stage directories
  every 50 ms from before the index command to after the import, plus a final stat.
  The peak total is the database, WAL and SHM bytes (`publicationPeakIncludes`) plus the
  rollback journal; stage directory bytes are recorded separately as
  `stagingPeakBytes`. On 2026-10-28 the owner ratified this method for `index.db`, `-wal`,
  `-shm` and the stage directories
  (https://github.com/SquashMerge/trellis/pull/405#issuecomment-6484495019), so
  `sqlitePeakMethodReviewed` is true. #1906 adds the journal. SQLite removes it at commit, so a sample can miss it:
  `peak.journal` is the largest one seen and `peak.samples` counts the samples.

  *Amended by [#1906: peak footprint for memory, and the rollback journal in the publication peak](../amendments/performance-gate-method/1906-footprint-and-journal.md).*

- Steady storage is read after a clean daemon stop. The owner ratified the combined
  canonical-evidence denominator on the same date (`denominatorRatified: true`): the
  raw SCIP artifact bytes plus the native evidence serialization. The runner cannot
  yet measure it: the repository defines no byte-exact native evidence serialization
  outside the test-support `native-capture` fixture exporter, so
  `denominator.status` stays `notMeasured`, `ratios.steady` is null and the steady
  ratio criterion is `notMeasured` until the owner defines that serialization. The
  absolute steady limit is evaluated.

## Qualification

`tools/semantic-contract/qualify-performance.py` `qualify(report, policy, cohorts)`.
A criterion is `notMeasured` in smoke, off the reference host, with a missing
repetition or with its instrumentation flag false. Wall uses the median of the
three raw samples; `rss` (the peak footprint) requires every sample within the limit; the steady ratio and
peak rows apply to medium and large only. Status precedence is `unqualified` >
`failed` > `notMeasured` > `passed`; `passed` needs a full qualified report from the
reference host with every repetition, denominator and peak value present
(`sqlitePeakMethodReviewed` and `denominatorRatified` are true). Runner stop reasons
are prefixed `preflight` or `fault`; only `preflight` reasons are read as
unqualified input by the qualifier, and a repetition with status `fault` also
makes the report unqualified.

*Amended by [#1906: peak footprint for memory, and the rollback journal in the publication peak](../amendments/performance-gate-method/1906-footprint-and-journal.md).*

The reference host is detected, never assumed: the profile id comes from
`benchmark-policy-v1.json` `referenceHost.profileId`, the profile file is
`hardware/<profileId>.json`, and the host is the reference when the platform is
Darwin and `hw.model` equals the profile's `observed.modelIdentifier`.

## Report schema

`report.json` (`formatVersion: 1`, `kind: "trellis.combined-gate-report"`, sorted
keys, trailing newline) and a deterministic `report.md`. Top level: `status`,
`statusReasons`, `authoritativeAcceptance`, `issue11`, `smoke`, `statements`,
`inclusion`, `campaign`, `policy`, `qualification`, `preparation`, `sizes`.

- `campaign`: argv, source (git HEAD, clean tree), binary path, SHA-256 and
  version, toolchain, hashes, `decoderVersion`, `schemaVersion`,
  `trellisEnvironment` (names of the `TRELLIS_*` variables the measured processes see), and `host`
  (`profileId`, `profilePath`, `profileSha256`, `modelIdentifier`, `reference`,
  `inventory`).
- `sizes[]`: `size`, `repetitions[]`, `median.wallSeconds`, `peakWorkerFootprintBytes`,
  `evaluations{wall, rss, steadyAbsolute, steadyRatio, peakRatio}`.
- repetition: `ordinal`, `status` (`completed|fault|notAttempted`), `startedAt`,
  `finishedAt`, `probe`, `batch`, `interval{wallSeconds, commands[]}` with CLI
  stdout and stderr inline, `daemonLog`, `pins`, `requests`, `nativeFacts`,
  `coverage`, `rss`, `storage`, `cleanup[]`, and `fault` when faulted.
- In smoke every time, RSS, timestamp and `host.inventory` is null, `host.reference` is
  false and `trellisEnvironment` is `[]`, so smoke reports are byte-identical.

*Amended by [#1906: peak footprint for memory, and the rollback journal in the publication peak](../amendments/performance-gate-method/1906-footprint-and-journal.md).*

## Commands

    python3 tools/verify-61-combined-gate.py --campaign-dir <dir> --smoke
    python3 tools/verify-61-combined-gate.py --campaign-dir <dir> [--binary <release trellis>]
    python3 tools/semantic-contract/qualify-performance.py --report <report.json>
    python3 tools/verify-61-combined-gate-test.py

Smoke runs the small cohort and generator, writes a batch against a fixed header,
and builds the report with no binary, daemon, Cargo or timing. Before an
authoritative campaign: coordinate the host, check load and take the verify lock;
the runner itself takes no lock.
