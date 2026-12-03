# Amendment (#1417): a pin records its qualified delta mode

- **Issue:** [#1417](https://github.com/SquashMerge/trellis/issues/1417)
- **Owner ruling:** deltas are gated on the qualified TypeScript version, and the delta mode is qualified per pin by the equality harness (owner, 2026-12-01, design questions 5 and 8; recorded on [#1417](https://github.com/SquashMerge/trellis/issues/1417))
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's rulings on #1417 (2026-12-01 design questions 1–8; 2026-12-02 option 2, order replay; 2026-12-02 option 1, admitted-evidence equality) and the supervisor's clarifications within them.
- **Amends:** [Decision 0017, item 5](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#decision), and the closed hardware profile shape of [Amendment 2](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-2-2026-10-23-hardware-profile-shape-check)

A `semanticProducers[]` entry of the hardware profile may record a `deltaMode`:
`{driverSha256, typescriptVersion, qualification: {harnessVersion, recordedOn, corpora, steps,
result}}`. It is the equality-harness result that qualifies the pin's delta mode (#1416).

- A Trellis build qualifies the delta mode only when `driverSha256` equals the driver compiled
  into it and `result` is `passed`. A unit test fails when they differ, so a driver change ships
  only with a new harness record.
- A re-pin, a driver change or another TypeScript version re-qualifies it.
- A host whose loaded TypeScript is not `typescriptVersion` emits full batches only: the pinned
  package's manifest does not pin its nested `typescript`.

The closed shape check of Amendment 2 accepts `deltaMode`, optional, with exactly these keys:
`driverSha256` and 64 lowercase hex, `typescriptVersion` non-empty, `harnessVersion` and `steps`
integers, `recordedOn` a date, `corpora` a non-empty list of names, and `result` `passed`.
