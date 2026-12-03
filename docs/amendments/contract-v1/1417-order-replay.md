# Amendment (#1417): scip-typescript deltas replay emission order

- **Issue:** [#1417](https://github.com/SquashMerge/trellis/issues/1417)
- **Owner ruling:** option 2, exact order replay; the resident emitter stays byte-identical to the scip-typescript CLI, a delta is closed only when replay proves it, and the replay set is capped; module augmentations escalate to a full run; a head move or busy store mid-use is a typed failure (owner, 2026-12-02; side rulings by the supervisor, 2026-12-02, recorded on [#1417](https://github.com/SquashMerge/trellis/issues/1417))
- **Date:** 2026-12-02
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's rulings on #1417 (2026-12-01 design questions 1–8; 2026-12-02 option 2, order replay; 2026-12-02 option 1, admitted-evidence equality) and the supervisor's clarifications within them.
- **Amends:** [Batch admission (#61)](../../semantic-evidence/contract-v1.md#batch-admission-61-amendment-owner-ruling-2026-10-26)

scip-typescript 0.4.0 names an anonymous type-literal member, or an object-literal property, with
the counter of whichever document first reaches it in program order, and keeps that name for the
rest of the run. A document's full-run output therefore depends on emission order and on edits to
documents it does not reference. The "Dependents" paragraph of [#1416: delta batches and inherited documents](1416-delta-batches.md) is extended for the
resident scip-typescript driver as follows. It adds to the attestation; it relaxes nothing.

- **Records.** For every document of its last emission, the driver keeps the reads and fills of
  the run's shared symbol table, in order.
- **Replay.** A delta step re-emits its dependents set (Δ and both reverse-reference closures),
  then replays the project in program order against a table rebuilt as the CLI builds it. A
  document outside the dependents set keeps its output only when its recorded reads see the same
  values and it reaches no node of a changed or deleted file; it then contributes its recorded
  fills. Every other document is indexed again at its position, with the table so far, and the
  cascade continues. The documents indexed again join the step set.
- **Cap.** A step indexes at most max(64, ⌈documents/4⌉) documents, where documents is the
  number of documents in the project. A step that would index more escalates to a full emission
  (`replay cap`).
- **Escalations.** As in the design: a change that affects global scope (except a global script
  whose shape is unchanged), an unknown base, an empty delta and a step that affects every
  document. In addition, a step that adds, removes or edits a module augmentation escalates.
- **Exactness** (owner ruling, 2026-12-02, on #1485). A delta stores exactly the admitted
  evidence a full run at the same revision would: every re-emitted document admits the same
  claims, by content, as the scip-typescript CLI's output for it. A full resident emission stays
  byte-identical to the CLI. The order of occurrences inside a SCIP document and the presentation
  text that [Decision 0002](../../semantic-evidence/decisions/0002-publication-rejoin.md) keeps
  out of every fact digest (documentation, signature and override documentation, diagnostics) are
  outside admitted evidence: Trellis reads a document's claims in canonical order, and a merged
  reference cites its claim by content ([#1490](1490-merged-reference-cites-by-content.md)).
  Both can follow the TypeScript checker's type-creation order, which only a full run reproduces.
  The equality harness qualifies this against the CLI, with order-coupling and union-member probes
  among its steps.

How a run ends with its server:

- **Kept.** The run holds the server's lease until its batch has published, and returns the
  server only then. A server is never kept for an emission whose basis did not publish.
- **A head change the run itself detects** at its use or publish boundary (while it syncs the
  worktree, or writes and publishes the batch), or a busy store found there, ends the run with
  that typed failure, `stale_basis` or the storage code, with no batch-command fallback; the next
  run retries. It is not a failure of the server, which is discarded. When it happens while the run
  prepares a new server's worktree, before the server starts, there is no server: the start is
  abandoned, and no failure and no back-off are charged. The same holds for a supersession that
  lands while the worktree is prepared: the start is abandoned as cancelled, without a failure or
  a back-off.
- **A newer head that makes the automatic owner supersede the run**, including while the resident
  reply is awaited, ends it `cancelled: superseded`: not a failure, no fallback, and the server is
  discarded. A run whose import is already accepted is no longer cancellable; it keeps the server
  if that import publishes.
- **An acquisition refused for policy or back-off reasons** (the runtime closing, the server busy
  with another use, a back-off after earlier failures, a battery or load gate) falls back to the
  batch command in the same run. No failure is charged: there was no server to fail.
- **A genuine failure** (a start that fails or is not ready in time, a driver error, any other
  failed sync, a failed artifact handoff) is charged to the server, which counts towards its
  back-off, and the run falls back to the batch command in the same run. The handoff stages the
  artifact and moves it into the run's `out/` last, and a fallback clears what a failed handoff
  left, so the batch command always starts from a fresh `out/`.
