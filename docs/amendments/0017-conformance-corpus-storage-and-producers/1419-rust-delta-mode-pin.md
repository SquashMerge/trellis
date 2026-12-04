# Amendment (#1419): rust-analyzer's qualified delta mode

- **Issue:** [#1419](https://github.com/SquashMerge/trellis/issues/1419)
- **Owner ruling:** the #1419 design was approved with recommendations Q1–Q10: closed SCIP deltas from a resident driver, released per target and pinned per target, under the producer ID `rust-analyzer`, covered by the existing trusted approvals, with the conservative body-only dependents rule, kept build data, a restart on an inputs change, #1417's cadence floors with an in-band cancel, and a byte-identical harness; the driver is built from the crates.io `ra_ap_*` crates that match the pin and carries the `StaticIndex::compute_only` patch (owner, 2026-12-02; recorded on [#1419](https://github.com/SquashMerge/trellis/issues/1419))
- **Date:** 2026-12-02
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1419 rulings (2026-12-02/03: the resident rust-analyzer driver, its release and pin flow) and Decision 0017 Amendment 8 as amended by #1498, as confirmed in review.
- **Amends:** [Decision 0017, item 5](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#decision), and the closed hardware profile shape of [Amendment 2](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-2-2026-10-23-hardware-profile-shape-check)

This extends [#1417: a pin records its qualified delta mode](1417-delta-mode-pin.md) to rust-analyzer.

rust-analyzer's `semanticProducers[]` entry may record a `deltaMode`:
`{driverSourceSha256, driverSha256: {<target>: <hex>}, rustAnalyzerVersion, qualification:
{harnessVersion, recordedOn, corpora, steps, result}}`. `driverSourceSha256` is the hash of
`drivers/rust-analyzer` (manifest, lockfile, the `ide` patch and every source file) that
build.rs computes; `driverSha256` names the released driver binary for each target it is
qualified on; `rustAnalyzerVersion` is the pin's version text as one of its pinned targets
reports it (the text differs between targets of one release, [#1498](https://github.com/SquashMerge/trellis/issues/1498)).

- **Qualified.** A Trellis build uses rust-analyzer's resident row only when the installed
  driver's SHA-256 is `driverSha256` for the build's target, `rustAnalyzerVersion` is the
  pin's version text on one of its targets, and `result` is `passed`. The resident ready check
  compares the driver's reported version with the host target's pinned text. Batch admission
  uses the host target's text only for descriptors that record the pin's text; a run on a
  hash-verified executable still records the text it reported, with no further comparison
  against the pin (Amendment 8, as amended by #1498). A unit test fails when `driverSourceSha256` differs from the
  checked-in driver sources, so a driver change ships only with a new release and harness record.
- **Harness.** `tools/resident-ra/harness.py` qualifies one driver binary per pin and target: a
  full emission byte-identical to `rust-analyzer scip`, as a whole index, at the start and at the
  end; every document emitted alone byte-identical to its bytes in the CLI's full run; and edit
  steps whose re-emitted documents equal the CLI's output for the edited tree (bytes, or else
  admitted evidence, which it records), whose other documents' CLI output is unchanged (the delta
  is closed), and whose must-escalate cases escalate. Corpora: the Trellis checkout, the
  `scip-rust-analyzer*` fixtures and any local Rust corpus.
- A re-pin, a driver change or another target re-qualifies it.

The closed shape check of Amendment 2 accepts this form for rust-analyzer: `driverSourceSha256`
64 lowercase hex, `driverSha256` a non-empty object from target triples to 64 lowercase hex,
`rustAnalyzerVersion` non-empty, and `qualification` as #1417 records it.
