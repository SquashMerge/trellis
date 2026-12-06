# Amendment (#1508): the dependents attestation is about admitted evidence

- **Issue:** [#1508](https://github.com/SquashMerge/trellis/issues/1508); spike [#1507](https://github.com/SquashMerge/trellis/issues/1507)
- **Owner ruling:** C3 (a): the delta bar is admitted-evidence equality with a full run, as in #1419; drift in inherited docstrings in hover text is accepted, since documentation is outside every fact digest under Decision 0002; amend the #1416 attestation wording to say so (owner, 2026-12-03; recorded on [#1508](https://github.com/SquashMerge/trellis/issues/1508))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1508 rulings (resident Pyrefly delta producer in 0.3 under the #1507 spike's conditions C1–C4; delta bar C3 (a), admitted-evidence equality), as confirmed in Prime's source review.
- **Amends:** [Batch admission (#61)](../../semantic-evidence/contract-v1.md#batch-admission-61-amendment-owner-ruling-2026-10-26)

This supersedes the first sentence of the "Dependents" paragraph of
[#1416: delta batches and inherited documents](1416-delta-batches.md), for every producer:

> Submitting a delta is the producer's attestation that it re-emitted every document whose
> **admitted evidence** from a full run at N would differ from its base output's.

Admitted evidence is what Trellis admits from a document: the occurrence, symbol-information and
relationship envelopes, with the fields [Decision 0002](../../semantic-evidence/decisions/0002-publication-rejoin.md)
digests. The presentation text Decision 0002 keeps out of every fact digest (documentation,
signature and override documentation, diagnostics) is outside it, as #1417's exactness rule
already put it outside the bar for a re-emitted document.

An inherited document may therefore carry presentation text a full run at N would give
differently, such as a docstring another module's edit changed that the document shows in a
hover. That text is the base's until the document is re-emitted or the periodic full
reconciliation replaces it. The equality harness compares inherited documents by admitted
evidence, and records where their bytes differ.
