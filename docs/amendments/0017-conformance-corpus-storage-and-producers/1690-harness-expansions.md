# Amendment (#1690): the harness checks the expansion sidecar

- **Issue:** [#1690](https://github.com/SquashMerge/trellis/issues/1690)
- **Owner ruling:** extend the resident rust-analyzer driver to emit call-ness, expansion origin, triggers and generated members, bounded and versioned, following #1419's pin and release flow (owner, 2026-12-13, on [#1690](https://github.com/SquashMerge/trellis/issues/1690)); the design's harness oracles, accepted with the owner's rulings of 2026-12-16/17 on [#1728](https://github.com/SquashMerge/trellis/pull/1728)
- **Date:** 2026-12-13
- **Ratification:** Ratified by the supervisor on 2026-12-17 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner-approved #1690 design (#1728, owner answers of 2026-12-17: separate CLI-identical sidecar, harness equality including inherited and sidecar-only cases), as confirmed in Prime's source review of #1732 (issuecomment-7804613369).
- **Amends:** [Decision 0017, item 5](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#decision)

This adds oracles to the **Harness** rule of
[#1419: rust-analyzer's qualified delta mode](1419-rust-delta-mode-pin.md), as
[#1545](1545-harness-relationships.md) left it. It relaxes nothing: the CLI byte oracle stays the
primary oracle, over the full emission, each document emitted alone, the edit steps, nested roots
and delta inputs. The sidecar format is section A2 of the design,
`docs/design/1690-producer-callness-and-reference-paging.md` ([#1728](https://github.com/SquashMerge/trellis/pull/1728)).

- **Protocol 2.** The harness speaks the driver's protocol 2: each request names
  `out/<id>.rax.json`, `ready` must announce sidecar format 1, and every `done` reply's sidecar
  must have the byte length and SHA-256 the reply echoes and hold one entry per document of the
  artifact, in the artifact's order.
- **Full emission.** The full sidecar is byte-identical at the start and at the end
  (`finalSidecarBytesEqual`), and every full emission between them equals the first.
- **Alone.** A document emitted alone has the same sidecar entry as in the full run.
- **Edit steps.** After each step, the harness makes a fresh full emission of the edited tree (an
  escalated or reloaded step is one). Each re-emitted document's entry equals its fresh entry,
  and each inherited document's base entry equals its fresh entry too: comparing an inherited
  entry only with the base would prove nothing. Each revert's entries equal the base's,
  including those a delta revert inherits from the edited tree.
- **A sidecar-only change.** A step marked `sidecarOnly` must leave some document's SCIP bytes
  unchanged while its entry changes, so the plan proves that the driver re-emits or escalates
  for such a change; the fixture corpus `expansions` has one (a `macro_rules!` body edit that
  turns a call into a non-call).
- **Protocol 1 still runs.** The driver's `ready` line names its protocol. A protocol-1 driver
  (before #1690) has no sidecar, so version 4 runs it with the CLI byte oracle and none of the
  sidecar oracles. A protocol-2 driver gets every oracle above. The result records
  `driverProtocol`, and `merge.py` joins only shards of one protocol. That lets version 4 land on
  the default branch, which the Linux qualify workflow runs from, before a protocol-2 driver is
  pinned.
- **Harness version 4.** These oracles are harness version 4. A shard record passes `merge.py`
  only with an equal full sidecar at the end. A driver qualified by an earlier version has no
  sidecar evidence, so a protocol-2 driver is qualified with version 4 before a pin names it. A
  failure keeps the target unpinned, and that target keeps `rust-analyzer scip`.
