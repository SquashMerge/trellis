# Amendment (#1558): a compiled-in driver's delta mode is qualified per target

- **Issue:** [#1558](https://github.com/SquashMerge/trellis/issues/1558)
- **Owner ruling:** gate it: delta mode for a resident producer runs only on platforms where that driver was qualified (owner, 2026-12-05; recorded on [#1558](https://github.com/SquashMerge/trellis/issues/1558))
- **Date:** 2026-12-05
- **Ratification:** Ratified by the supervisor on 2026-12-05 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-05 ruling on #1558 (gate delta mode to qualified platforms), as confirmed in Prime's source review. The scip-java supersession below was ratified by the supervisor on 2026-12-06 under the same delegation and the owner's 2026-12-05 platform-gating ruling.
- **Amends:** [Decision 0017, item 5](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#decision), the closed hardware profile shape of [Amendment 2](../../semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md#amendment-2-2026-10-23-hardware-profile-shape-check), and [T02 — Locations and store responsibilities](../../local-topology.md#t02--locations-and-store-responsibilities)

This changes the record of [#1417: a pin records its qualified delta mode](1417-delta-mode-pin.md)
and supersedes its single `driverSha256`. It brings scip-typescript's record to the per-target
form of [#1419: rust-analyzer's qualified delta mode](1419-rust-delta-mode-pin.md) and
[#1508: Pyrefly's qualified delta mode](1508-pyrefly-delta-mode-pin.md).

This also supersedes the single `driverSha256` of
[#1547: scip-java's qualified delta mode](1547-java-delta-mode-pin.md): scip-java's record names
its driver per target, with `launcherSha256` unchanged; the closed shape check accepts
`driverSha256` as a non-empty object from target triples to 64 lowercase hex for scip-java.

An unqualified delta path can produce wrong evidence with no visible failure, while its fallback, a
batch run, is only slower. The equality harness qualifies a driver on the target it ran on, so a
record names the targets it holds for.

scip-typescript's `deltaMode` is `{driverSha256: {<target>: <hex>}, typescriptVersion,
qualification: {harnessVersion, recordedOn, corpora, steps, result}}`. `driverSha256` names the
compiled-in driver for each target the harness passed on. The driver is one file, so every target's
hash is the same; a target is listed only once the harness has passed there.

- **Qualified.** A Trellis build qualifies scip-typescript's delta mode only when `driverSha256`
  for the build's target equals the driver compiled into it and `result` is `passed`. A unit test
  fails when a recorded target's hash differs from the compiled-in driver, so a driver change
  still ships only with a new harness record.
- **Unqualified target.** A build for a target the record does not name does not use
  scip-typescript's resident row. An automatic run keeps the batch command and records
  `resident: not qualified` in `run.json`'s `resident`, the note a native driver's run records
  ([#1419: rust-analyzer's resident row runs the released driver](../local-topology/1419-rust-analyzer-resident.md)).
  This replaces `resident: full (not qualified)` for scip-typescript in
  [#1417: what a resident server's directory holds](../local-topology/1417-resident-server-files.md):
  such a build starts no resident server for it.

  *Superseded for scip-typescript by [#1575](1575-typescript-full-on-unqualified-targets.md): its resident driver stays on and emits in full only.*
- **One lookup.** Every producer's record is read the same way: the driver hash for the build's
  target, when `result` is `passed`. A later producer with a compiled-in driver records its
  `driverSha256` per target too.
- The existing qualification (harness version 3, 2026-12-02) ran on Apple Silicon macOS and is
  recorded under `aarch64-apple-darwin` only. Qualifying another target adds its entry
  ([#1554](https://github.com/SquashMerge/trellis/issues/1554) for Linux).
- A re-pin, a driver change, another TypeScript version or another target re-qualifies it.

The closed shape check of Amendment 2 accepts this form for scip-typescript: `driverSha256` a
non-empty object from target triples to 64 lowercase hex, `typescriptVersion` non-empty, and
`qualification` as #1417 records it. The single-hash form is no longer accepted.
