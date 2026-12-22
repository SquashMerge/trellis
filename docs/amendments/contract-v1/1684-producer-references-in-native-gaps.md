# Amendment (#1684): admit producer references inside native gaps

- **Issue:** [#1684](https://github.com/SquashMerge/trellis/issues/1684)
- **Owner ruling:** Build [#1684](https://github.com/SquashMerge/trellis/issues/1684) phase 1: admit and report proved references without inferring calls, and use a disclosed synthetic TypeScript fixture when native measurement already covers the use.
- **Date:** 2026-12-13
- **Ratification:** Ratified by the supervisor on 2026-12-16 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1684 rulings (2026-12-13) admitting validated producer references inside native capability gaps as ordinary references on every relevant surface, through the gate-2-approved brief, as confirmed in Prime's source review of #1721.
- **Amends:** [Measured anchor joins](../../semantic-evidence/contract-v1.md#measured-anchor-joins), [Coverage reasons (#520)](../../semantic-evidence/contract-v1.md#coverage-reasons-520), [Publication-time rejoin](../../semantic-evidence/contract-v1.md#publication-time-rejoin-of-captured-scip-evidence-11a), [Shared semantic payloads](../../semantic-evidence/contract-v1.md#shared-semantic-payloads-680), [#1656 delta copy eligibility and records](1656-delta-copies-unaffected.md#amendment-1656-a-delta-copies-its-unaffected-inherited-documents-from-the-head)

## Admission and proof

Exact compatible native joins still run first. An otherwise unjoined non-definition
occurrence may author a separate producer reference only when its validated, nonempty
half-open UTF-8 scalar-boundary span is fully contained in one recorded `reference`
gap of the selected document version. `Unsupported` alone, an unavailable family,
and the union of adjacent gaps do not prove containment. Scoped symbol resolution
and alias deduplication must yield exactly one canonical indexed internal declaration.
Keep the existing non-call role derivation; `reference` is a native evidence family,
not a new semantic role. The native `Reference` and `Call` invariants are unchanged.
No native occurrence ID, call, or invocation proof is minted; neither the occurrence
nor its enclosing range suffices to prove a call.

A fact binds source document, version and revision, span, canonical target, selected
basis, provenance and optional owner. Its `derivedFrom` identifies one deduplicated,
authenticated raw `occurrence` by `capturedProofId`, record kind and full `factDigest`;
a span or hash alone does not close the proof. Count each distinct authenticated raw
claim once at settlement and each `(source document, source version, span, canonical
target)` once in results. An equivalent resolved native reference wins. Otherwise
choose the proof in eligible producer selection order, then by smallest fact digest
within the producer (#1490), then by captured proof ID. All displayed proof fields
come from that one claim.

*Amended by [#1690: a use inside a `callee` gap may be a producer call, and its extension orders the proofs](1690-producer-calls.md#producer-calls).*

*Amended by [#1690: a use an expansion generates is admitted by its trigger's gap](1690-generated-uses.md#generated-uses).*

The optional owner is the unique innermost measured declaration containing the whole
span. Discard strict containing ancestors; equal or incomparable innermost candidates
leave the owner absent. An ineligible innermost owner does not promote an outer one.
An unowned reference remains visible by target and by document.

## Settlement and publication

- `CrossesReferenceGap` is a typed unmatched occurrence skip, not an opaque skip.
  It publishes no fact and blocks proof for every intersected `reference` gap.
- `MissingReferenceTarget` (including external-only resolution) and
  `AmbiguousReferenceTarget` in a proved gap are typed occurrence skips. Each counts
  once as unrecovered opaque evidence, publishes no fact, and blocks the containing
  region. Other unmatched or unsupported claims keep their existing disposition.
- A recovered occurrence leaves the opaque-skip count; the opaque reason clears only
  when no such skips remain. Other partial reasons, failure reasons, and the measured
  call partitions stay intact. A located reference-relevant skip blocks each
  intersected region; an applicable unlocated skip blocks the document. A lower skip
  count is not proof of coverage.
- [#652](../../semantic-evidence/contract-v1.md#per-document-invalid-range-652)
  still excludes a document with an empty or reversed primary or enclosing non-marker
  range (`partial`, `invalid_range`, `reasons.capped`, no observed roles). Genuine
  authenticated markers and valid sibling documents are unaffected. Other malformed
  positions (including negative, out-of-bounds and nonscalar positions) remain
  artifact-fatal, even in excluded or capped documents. Artifact, aggregate-budget
  and forbidden capture or generated job-basis mismatches still reject atomically.

Use that same settlement in external and generated admission, full, staged and
streamed publication, delta re-settlement and stored-original rejoin. In an authorized
same-byte rejoin, prove destination selection and source association, the region and
current target. Preserve original raw proof and captured basis; derive destination
provenance only under the existing rejoin rules, including the #650 retained-run
exception. A previously authored fact without proved destination source association
takes the selected-source failure path. Do not retroactively author a previously
unmatched use, carry offsets to edited bytes, or turn a missing or ambiguous destination
target into an external one. Omit dependent facts whose targets can no longer be proved.

Store the separate facts and reference-region proof in the existing semantic payload.
Only the destination's publication manifest selects the payload at that revision.
In addition to the existing authenticated capture, dependency and selected-base guards,
[#1656 delta copy](1656-delta-copies-unaffected.md) and retained witness reuse must
prove unchanged reference inventory, skip outcome, owner and target dependencies,
and destination selection. Copy both facts and proof when proved; otherwise re-settle
(fall back from LOCAL to FULL as applicable). The Java witness-only exclusion stays.
Write, retire and collect facts, region proof and tallies with the existing semantic
transaction and payload lifecycle. Ordinary reads do not re-attest source. Invalid
staged proof, lost publication CAS or storage fault leaves the prior generation selected
with no facts, proofs or tallies leaked from the failed replacement. This is distinct
from a separately committed refresh selecting an attributable typed producer failure.

The derived index is rebuilt, not migrated. Against the approved seed, the planned
change is schema 54 → 55. If [#1669](https://github.com/SquashMerge/trellis/issues/1669)
lands first, rebind to the next free schema (`main` + 1) at merge. Durable state,
including the request queue, is unchanged.

## Implementation approval and limits

The owner-designated supervisor approved the exact
[design note](../../design/1684-producer-evidence-in-native-gaps.md) and technical brief
for implementation at Gate 2 (run 1684, 2026-12-14), under the owner's 2026-12-13
rulings. The approved SHA-256 values are
`5bbef47b95beb7a8fded913b96daf774af6bfa02ffad7c9e6b9232169b1e62aa` for the note and
`e7a84342ed1f6fd27a2a3cd59485abb1c67bf3bd21a480d05adcb84950d759c1` for the brief.
The note's draft header is historical; implementation approval is not ratification
of these amendments.

The offline normalized corpus remains native-join-only. The TypeScript acceptance case
uses ordinary scip-typescript-form input with a test-only same-version snapshot:
remove the measured template-literal reference candidate before recording the synthetic
gap, and keep the unmodified native snapshot as the exact-join control. It is not a
real production extraction gap. The Rust positive witness requires a genuine pinned
rust-analyzer capture and a production native gap; the existing partial-call fixture
is a control, not proof of recovery.

The supervisor measures on the host after implementation: compare fresh derived
rebuilds with baseline and candidate binaries at the same source revision, producer
inputs and settings, scopes and query corpus. Count distinct recovered references,
distinct caller subjects with changed reference results, and documents removed from
the reference-relevant incomplete set under the same fallback. The implementation
supplies the comparison inputs; this record asserts no counts. Phase 2
([#1690](https://github.com/SquashMerge/trellis/issues/1690)) is out of scope: no call-ness,
expansion or trigger evidence, expansion origin, or generated members.
