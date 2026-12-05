# Amendment (#1545): the delta harness compares relationships

- **Issue:** [#1545](https://github.com/SquashMerge/trellis/issues/1545)
- **Owner ruling:** a resident delta stores exactly the admitted evidence a full run would (owner, 2026-12-02, on [#1485](https://github.com/SquashMerge/trellis/pull/1485); [#1417's exactness rule](../contract-v1/1417-order-replay.md)), and Decision 0002 admits one relationship envelope per `SymbolInformation.relationships` entry; #1545 records that the rust-analyzer harness's comparison left relationships out and asks for the pin to be re-qualified with them
- **Date:** 2026-12-02
- **Ratification:** Ratified by the supervisor on 2026-12-05 under the owner's amendment-ratification delegation (2026-11-08); it applies the owner's C3 (a) ruling (admitted-evidence equality with a full run) to every field Decision 0002 digests, relationships included, as confirmed in Prime's source review.
- **Amends:** [Decision 0017, item 5](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#decision)

This makes the **Harness** rule of
[#1419: rust-analyzer's qualified delta mode](1419-rust-delta-mode-pin.md) say what its
"admitted evidence" fallback compares. It relaxes nothing.

- **Admitted-evidence equality.** Where a re-emitted document's bytes differ from the CLI's,
  `tools/resident-ra/harness.py` compares the two documents' admitted evidence
  (`tools/resident-ra/scip_read.py` `evidence`): every field
  [Decision 0002](../../semantic-evidence/decisions/0002-publication-rejoin.md) digests, so each
  symbol's relationships too, as the sorted list, duplicates preserved, of (target symbol, `is_reference`,
  `is_implementation`, `is_type_definition`, `is_definition`). A relationship added, removed,
  retargeted or with a flag changed is a mismatch. The comparison never skips a field it does
  not know: when it is reached, a field SCIP 0.10.0 does not define, or one with another wire
  type, anywhere in either document, relationships included, fails the corpus. Byte-identical
  documents and indexes pass on their bytes without it: every field, known or not, is then
  equal, so they admit the same evidence, and admission validates every field when Trellis
  imports the artifact (Decision 0002). The same holds for a delta step's revert, and the result
  records the counts for both re-emitted documents and delta reverts; full-emission reverts are
  held to byte equality.
- **Harness version 3.** The comparison above is harness version 3. A `deltaMode`
  qualification recorded by an earlier version does not show that a delta's relationships equal
  the CLI's, so the pin's target is qualified again with version 3 before a release ships the
  pinned delta mode.
