# Amendment (#1416): reuse within a delta

- **Issue:** [#1416](https://github.com/SquashMerge/trellis/issues/1416)
- **Owner ruling:** cross-batch payload reuse is allowed only for a delta's inherited documents, which reuse their base batch's payloads; general cross-batch reuse for fresh full runs stays deferred (owner, 2026-11-30; recorded on [#1416](https://github.com/SquashMerge/trellis/issues/1416))
- **Date:** 2026-11-30
- **Ratification:** Ratified by the owner on 2026-11-30.
- **Amends:** [Decision 0021, item 4](../../semantic-evidence/decisions/0021-shared-semantic-payloads.md#decision), [Shared semantic payloads (#680)](../../semantic-evidence/contract-v1.md#shared-semantic-payloads-680), [T06 shared semantic payloads (#680)](../../local-topology.md#shared-semantic-payloads-680)

D4 deferred cross-batch reuse to its own owner decision. This amendment rules on it for
[delta batches](../contract-v1/1416-delta-batches.md) only.

- An **inherited** document of a delta is keyed by its base batch: the base descriptor digest
  and captured revision. The rest of the D4 key is unchanged: producer identity, document
  version, dependency terms and the join-inputs digest. When that key matches, the document
  reuses the base payload. D6 and the #826 unavailable-S rule still exclude a payload from reuse.
- An inherited document whose key misses is settled again from its base raw proofs against the
  effective batch, and keyed by the delta batch. A dependency term that differs at N is one way
  to miss. Every re-emitted document is also keyed by the delta batch.
  *Amended by [#1656: a delta copies its unaffected inherited documents from the head](../contract-v1/1656-delta-copies-unaffected.md).*
- No other payload crosses batches. A full batch reuses nothing from an earlier batch, and
  general cross-batch reuse for fresh full runs stays deferred to its own owner decision.

Validation, D3's per-revision freshness rows, the join-inputs digest and the S = FULL oracle are
unchanged.
