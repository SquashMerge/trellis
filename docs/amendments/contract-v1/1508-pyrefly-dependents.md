# Amendment (#1508): Pyrefly's dependents are its re-solved modules

- **Issue:** [#1508](https://github.com/SquashMerge/trellis/issues/1508); spike [#1507](https://github.com/SquashMerge/trellis/issues/1507)
- **Owner ruling:** build the resident Pyrefly delta producer in 0.3, as #1419 did for rust-analyzer, under the #1507 spike's conditions: the three-hunk Pyrefly patch (C1), the confirmed reload triggers with site-packages fingerprinted by the driver (C2), admitted-evidence equality with a full run as the delta bar (C3 a), a full emission from a fresh state (C4), and a cancel that names its request (owner, 2026-12-03; recorded on [#1508](https://github.com/SquashMerge/trellis/issues/1508))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1508 rulings (resident Pyrefly delta producer in 0.3 under the #1507 spike's conditions C1–C4; delta bar C3 (a), admitted-evidence equality), as confirmed in Prime's source review.
- **Amends:** [Batch admission (#61)](../../semantic-evidence/contract-v1.md#batch-admission-61-amendment-owner-ruling-2026-10-26)

The "Dependents" paragraph of [#1416: delta batches and inherited documents](1416-delta-batches.md),
as [#1508: the dependents attestation is about admitted evidence](1508-dependents-admitted-evidence.md)
words it, is applied to the resident Pyrefly driver as follows. It adds to the attestation; it
relaxes nothing beyond that wording.

**Dependents set.** Pyrefly's incremental state re-solves a module when anything it read
changed, and its SCIP writer writes a module's document from the solutions hook of that module's
solve. A delta step marks the step's changed documents modified, runs one transaction over the
checked files, and re-emits every module the transaction solved; the writer keeps the last
document of a module solved more than once. Documents share no state, so no order replay is
needed. A delta from a base re-emits every module solved in any step since that base, each at its
latest emission.

**Escalations and reloads.** A step that changes an input the check reads only at its start
needs a new server, and in version 1 so does a step that adds, deletes or renames a document
([#1508: Pyrefly's resident row runs the released driver](../local-topology/1508-pyrefly-resident.md)).
An unknown base, an empty delta and a step that affects every document escalate to a full
emission, as #1417's rules say.

**What the writer reads that Pyrefly does not record**, from the #1507 spike's audit:
- other modules' source text, for docstrings in hover text, and their exports, for re-export
  chains and descriptors. The spike's adversarial edits found no admitted evidence through them;
  docstrings inherited in hover text are presentation, which the attestation's wording excludes;
- configuration, pytest's config files, installed packages' `dist-info` and the project's own
  package: these are the reload triggers above.

**Documented limits**, which the periodic full reconciliation corrects:
- an edit inside an installed module that leaves its package's top-level directory entry
  unchanged;
- a module outside the worktree that a config's search path names.

**Exactness.** A full resident emission equals `pyrefly check --report-scip`. A re-emitted
document is held to the admitted-evidence bar of #1417's exactness rule; the harness records
byte equality where it holds.
