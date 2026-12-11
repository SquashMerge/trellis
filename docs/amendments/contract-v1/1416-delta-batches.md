# Amendment (#1416): delta batches and inherited documents

- **Issue:** [#1416](https://github.com/SquashMerge/trellis/issues/1416); consumers [#1417](https://github.com/SquashMerge/trellis/issues/1417) and [#1418](https://github.com/SquashMerge/trellis/issues/1418)
- **Owner ruling:** a delta batch names one full base and inherits the documents it does not re-emit; only closed deltas, from a pin qualified by the delta-equals-full harness, are admitted, and their inherited documents compare freshness against the delta's capture; the resident emitter has its own producer identity; no `nativeExecutable` exemption (owner, 2026-11-30; recorded on [#1416](https://github.com/SquashMerge/trellis/issues/1416))
- **Date:** 2026-11-30
- **Ratification:** Ratified by the owner on 2026-11-30.
- **Amends:** [Batch admission (#61)](../../semantic-evidence/contract-v1.md#batch-admission-61-amendment-owner-ruling-2026-10-26), [Generated batches (#21)](../../semantic-evidence/contract-v1.md#generated-batches-21-amendment-owner-ruling-2026-10-30-21), [Basis and freshness](../../semantic-evidence/contract-v1.md#basis-and-freshness)

A producer may re-emit only the documents an edit affects, in a **delta batch** that names a
base batch and inherits the documents it does not re-emit. Payload reuse for inherited
documents is in [#1416: reuse within a delta](../0021-shared-semantic-payloads/1416-delta-reuse.md).
Orchestration, including periodic full reconciliation, is in
[#1416: delta runs](../local-topology/1416-delta-runs.md).

**Form.** Every descriptor carries the required, nullable key `delta`. It is `null` for a full
batch. For a delta it is `{baseDescriptorSha256, baseSourceRevision}`, naming a full batch of the
same producer. The closed grammar rejects a descriptor without the key, and `formatVersion`
stays 1 (pre-release). Source pages still partition the complete captured inventory at the
delta's own `sourceRevision` N. Coverage pages still give every source document of a requested
language exactly one disposition, which is now one of three: one original artifact, one
exclusion, or `inherited`. The delta's 1–64 original artifacts hold only the documents it
re-emits. Only a `trellisRun` may be a delta, and only from a producer whose pinned profile
declares a qualified delta mode (below).

**Admission.** A delta is admitted only when all of these hold. Otherwise the whole batch is
rejected, typed `invalid_request: delta base`, and nothing publishes.
1. The base is a full batch (`delta: null`) and is the base of the producer's selection at the
   head: either the selected batch itself, or the base of a selected delta. A delta never names
   a delta.
2. Base and delta have the identical `producer` descriptor (ID, version and executable hash),
   trust profile, `generation.runtime` and
   [producer settings](../../semantic-evidence/producer-provisioning.md#project-settings).
3. The base's captured revision C and N have equal toolchain, config and dependency hashes. A
   Trellis upgrade changes the toolchain hash, so after one, deltas resume only once a full run
   has published.
4. An `inherited` document has a disposition in the base and the same key, content hash and
   byte length at N as at C. Every document of a requested language that was added or changed
   since C is either covered by a delta artifact or excluded.

An inherited document takes its base disposition: its base artifact and raw proofs, or its
exclusion. A base document that is neither inherited nor present at N is not part of the delta.

**Producer identity.** A producer with a delta mode is its own pinned profile, with a producer
identity distinct from any batch-only profile of the same tool. Its driver's hash is an entry of
`generation.runtime`. By rule 2, a batch from another profile, such as a CLI run, is never its
base, so its first full emission is.

**Dependents.** Submitting a delta is the producer's attestation that it re-emitted every
document whose output from a full run at N would differ from its base output. Trellis checks
admission rules 1–4 but not this attestation. A producer that cannot bound the dependents of a
change emits a full batch; there is no delta with unproven dependents.

**Qualification.** A pinned profile declares a qualified delta mode only with a recorded
equality-harness result for that pin, and re-pinning re-qualifies. The harness runs edit
sequences that include a change of a document's module status, signature and inferred-type
edits, additions, deletions, renames and reverts. On every step it publishes the delta at N.
Separately, it imports a full run of the same profile at N. It then compares the two revisions'
evidence document by document:
- **Compared.** The harness compares every field of the two revisions' evidence except the
  normalized fields listed below. That includes:
  - every field of each `Coverage` row, including `requested` and `selected`;
  - every field of each `SemanticBasis`, including `lookupDependencies`;
  - every field of each semantic record and of its `Provenance`.

  Each record's raw proof is compared by raw kind and `factDigest`. That proof is the captured
  envelope of a captured provenance, or the `derivedFrom` link of a minted one. The envelope
  names no capture or artifact, so equal per-document output gives equal digests.
- **Normalized.** Only the fields that name a capture or an original artifact are normalized:
  - `Provenance.id`;
  - every record-level `provenanceId` link, consistently with `Provenance.id`, after the linkage
    is verified on each side;
  - whether the provenance is captured or minted (`derivedFrom` null or not), and
    `derivedFrom.provenanceId`;
  - the proof's `capturedProofId`;
  - the `SemanticBasis` fields `revisionId`, `sourceManifestHash` and `artifactHash`.
- **Checked per side.** Each normalized field must still be correct for its own capture:
  - an inherited document's, against the base batch and C;
  - a re-emitted document's, against the delta batch and N;
  - the full run's, against its own batch and N.

  A provenance that names the wrong batch, artifact or capture fails the harness even when the
  compared fields match.

The harness qualifies the producer's dependents analysis. It is not the S = FULL oracle, which
is unchanged: a completed S still equals FULL over the same effective batch, with no field
normalized.

**Join and publication.** The join treats the **effective batch** as one batch: the base
artifacts for inherited documents, and the delta artifacts for re-emitted documents. A
re-emitted document replaces its base copy, including its symbol information. Every validation
rule, per-document cap and exclusion applies per artifact, unchanged. The delta publishes the
producer's whole effective contribution in one compare-and-swap transaction, as any batch does,
and the revision's selection names both the delta and its base. FULL, for a selection with a
delta, is the from-scratch join of its effective batch, and a completed S still equals that FULL.
*Amended by [#1656: a delta copies its unaffected inherited documents from the head](1656-delta-copies-unaffected.md).*

**Proof identity.** An inherited document keeps its base raw proofs: its `capturedProofId`,
`factDigest`, `artifactHash` and `SemanticBasis` name the base artifact and capture C. Decision
0003 occurrence IDs are native and unchanged.

**Strict basis.** The generated-batch strict basis rule applies to a delta unchanged. In
addition, when the import worker rechecks the head, the base must still be the base of the
producer's selection; otherwise the request is terminal `stale_basis: base batch changed`. The
recheck repeats on every revision-conflict retry. The #650 recovery exception does not apply to
a delta.

**Freshness.** For the evidence of an inherited document, rule 2 compares against the delta's
capture N, not against its basis revision C: N's producer-language manifest, toolchain, config,
dependency and producer. Rule 1 is unchanged; admission rule 4 makes an inherited document
unchanged since C. At N, inherited and re-emitted evidence are therefore `fresh` exactly when
every component matches, and later publications compare against N. The `SemanticBasis` record is
unchanged, and historical presentation still compares its captured revision, so retained
historical evidence is never relabelled `fresh`. The #650 exception is unchanged.
