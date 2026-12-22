# Amendment (#1690): the descriptor's expansion extensions

- **Issue:** [#1690](https://github.com/SquashMerge/trellis/issues/1690)
- **Owner ruling:** extend the resident rust-analyzer driver to emit call-ness, expansion origin, triggers and generated members, bounded and versioned (owner, 2026-12-13, on [#1690](https://github.com/SquashMerge/trellis/issues/1690)); the design, accepted with the owner's rulings of 2026-12-16/17 on [#1728](https://github.com/SquashMerge/trellis/pull/1728); the descriptor stays format 1 with an optional `extensions` field (supervisor decision, 2026-12-17)
- **Date:** 2026-12-17
- **Ratification:** Ratified by the supervisor on 2026-12-20 under the owner's amendment-ratification delegation (2026-11-08). It implements the owner-approved #1690 design (slice 3, D5), and Prime2 cleared the source at 23c9545f.
- **Amends:** [Batch admission](../../semantic-evidence/contract-v1.md#batch-admission-61-amendment-owner-ruling-2026-10-26)

This amends [#1684: producer references in native gaps](1684-producer-references-in-native-gaps.md)
for slice 3 of the design (`docs/design/1690-producer-callness-and-reference-paging.md`, B1 to B3):
the reader, its storage and the descriptor. It publishes no new facts. Producer calls, the anchor
and trigger, owners, proof variants, generated members and positive call coverage are added to
this file by the slices that publish them. Native `Call` and `CallBinding` records are unchanged.

- **`extensions`.** A descriptor may carry the optional, closed field
  `extensions: [{artifactOrdinal, kind, version, relativePath, byteLength, sha256}]`.
  `formatVersion` stays 1. An absent field means the batch has no extensions, so every
  descriptor written without it, whether retained, queued or supplied by the owner, stays valid
  and admits as before. A present field names at least one entry, and only a batch a Trellis
  run generated carries one. Each entry names an artifact of the batch, at most one per
  artifact; its `kind` is `rustAnalyzerExpansions` and its `version` 1; its `byteLength` is
  within the extension bound (128 MiB); its `sha256` is 64 lowercase hex characters; and its
  `relativePath` is its own, under the batch root like every other named file. `artifacts`
  stays SCIP-only.
- **The sidecar.** Its format is the design's A2, closed, with one entry per document of the
  paired artifact, in the artifact's order. Each entry names its part (`resident`, `cache` or
  `bare`, B1a). A `bare` entry has status `none` and no records; only a `bare` entry is
  `none`.
- **Admission.** Staged admission copies the sidecar, authenticates the copy against its
  entry, and validates it against the authenticated artifact copy and the captured texts:
  coverage, each entry's text hash, every use against its SCIP occurrence (a non-definition,
  with the same range), every range in its document version, the order that rules out a
  repeated document, trigger, annotation or generated or member key, each trigger's counts,
  and the bounds. Every sidecar of a batch, and a delta base's re-decoded entries, share one
  budget of bytes (the extension bound), records (the staged-row bound) and live memory (the
  batch live budget), each charged from a sidecar's bytes before it is decoded. A failure is a typed
  import failure, `producer_output_invalid`; publication is atomic, so the prior generation
  stays selected.
- **Storage.** A capture keeps its sidecar's bytes beside its SCIP bytes, and the sidecar's
  SHA-256 beside the artifact hash, which is unchanged. A retained or witnessed capture is
  reused only when its stored sidecar hash is the one its descriptor names.
- **Deltas.** A delta carries extensions exactly when its base does; a delta of a run whose
  parts have no sidecar then pairs its documents with `bare` entries. Each base artifact that an
  inherited document is assigned to has its stored sidecar re-decoded under the base identity,
  and the inherited documents' entries validated, within the batch's budget.
- **Raw proof record kinds.** `semantic_raw_proofs.record_kind` also admits `useExtension`,
  `generatedUse` and `generatedMember`, for the slices that publish extension records.
  *Amended by [#1690: staged admission writes `useExtension` claims](1690-producer-calls.md#use-extensions).*
