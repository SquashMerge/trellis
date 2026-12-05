# Amendment (#1508): Pyrefly's qualified delta mode

- **Issue:** [#1508](https://github.com/SquashMerge/trellis/issues/1508); spike [#1507](https://github.com/SquashMerge/trellis/issues/1507)
- **Owner ruling:** build the resident Pyrefly delta producer in 0.3, as #1419 did for rust-analyzer: the driver binary is built and released per target like the rust-analyzer driver, and the pin records its `deltaMode`; qualification by an equality harness like #1419's, on Trellis's Python files, `rich` and the #1418 probe corpus, run in CI on Linux (owner, 2026-12-03; recorded on [#1508](https://github.com/SquashMerge/trellis/issues/1508))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1508 rulings (resident Pyrefly delta producer in 0.3 under the #1507 spike's conditions C1–C4; delta bar C3 (a), admitted-evidence equality), as confirmed in Prime's source review.
- **Amends:** [Decision 0017, item 5](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#decision), and the closed hardware profile shape of [Amendment 2](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-2-2026-10-23-hardware-profile-shape-check)

This extends [#1419: rust-analyzer's qualified delta mode](1419-rust-delta-mode-pin.md) to Pyrefly.

Pyrefly's `semanticProducers[]` entry may record a `deltaMode`:
`{driverSourceSha256, driverSha256: {<target>: <hex>}, pyreflyVersion, qualification:
{harnessVersion, recordedOn, corpora, steps, result}}`. `driverSourceSha256` is the hash of
`drivers/pyrefly` (manifest, lockfile, the Pyrefly patch and every source file) that build.rs
computes; `driverSha256` names the released driver binary for each target it is qualified on;
`pyreflyVersion` is the pin's version text.

- **Qualified.** A Trellis build uses Pyrefly's resident row only when the installed driver's
  SHA-256 is `driverSha256` for the build's target, `pyreflyVersion` is the pin's version text,
  and `result` is `passed`. A unit test fails when `driverSourceSha256` differs from the
  checked-in driver sources, so a driver change ships only with a new release and harness record.
- **Harness.** `tools/resident-pyrefly/harness.py` qualifies one driver binary per pin and
  target against the pinned `pyrefly check --report-scip`, run on the same tree with the batch
  row's arguments: a full emission byte-identical to the CLI's index at the start and at the end;
  edit steps whose re-emitted documents equal the CLI's output for the edited tree (bytes, or else
  admitted evidence, which it records), whose other documents' CLI output keeps its admitted
  evidence (the delta is closed; [#1508: the dependents attestation is about admitted evidence](../contract-v1/1508-dependents-admitted-evidence.md)),
  and whose must-reload cases reload; a full and a delta cancelled in band. Corpora: the #1418
  probe corpus with adversarial and reload probes, `rich` 15.0.0 fetched from PyPI by its hash,
  and Trellis's Python files.
- **Release.** A tag `pyrefly-driver-<first 12 hex of driverSourceSha256>` builds the driver for
  the release targets and publishes it; a Trellis release fetches the pinned binary for each
  target and ships it beside `trellis`.
- A re-pin, a driver change or another target re-qualifies it.

The closed shape check of Amendment 2 accepts this form for Pyrefly: `driverSourceSha256` 64
lowercase hex, `driverSha256` a non-empty object from target triples to 64 lowercase hex,
`pyreflyVersion` non-empty, and `qualification` as #1417 records it.
