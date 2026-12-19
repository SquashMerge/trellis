# Design note: one settlement pass for the warm delta join (#1780)

**Status: proposed, for review before building.** By the owner's rule of 2026-12-19,
performance work on a soundness-critical path gets a short design note, reviewed before any
code. This note proposes no contract change (§7). It asks the owner two questions (§9).

The code it describes is not on main yet. It is on #1669's integration branch at `736b0f50`.
Paths and line numbers below refer to that commit.

## The problem

[#1780](https://github.com/SquashMerge/trellis/issues/1780): on a one-line edit to the Trellis
checkout, the warm delta import (claim to CAS) takes **15.0 s**, and edit-to-done takes
**18.7 s**. The #1669 targets are **at most 6 s** import and **at most 12 s** edit-to-done.
`join_staged` is one unmarked block of **10.09 s**, 67% of the import.

#1780's trace of the signed `05f863ba` build gives this split:

| Phase | Time | What it covers |
|---|---:|---|
| `stage_batch` | 3.01 s | source inventory pass 1.76 s; base artifact pass 1.21 s (warm admission, partition and sparse decode) |
| `join_staged` | 10.09 s | no inner markers |
| publish | 1.72 s | payload prewrites 0.70 s; witness, guards, CAS and commit 0.97 s |
| outside the import | about 3.7 s | watcher, native catch-up, run record |

The delta has **778** producer documents. The frozen partition copied **733** and
materialized **44**. With the edited file, that leaves **45** documents to settle. Only
**7** new payloads were written.

## 1. What `join_staged` does on a warm hit

`join_staged` (`staged.rs` 3549) calls `warm::join` (`staged/warm.rs` 630–889). On a hit,
`warm::join` runs these steps, in order:

| # | Step | Code | Budget charged |
|---|---|---|---|
| 1 | Load the current witness rows (`rows::load_current`) and reset the stage's join tables for this attempt (`reset_for_destination`). | warm.rs 650–665 | none |
| 2 | Reserve the receipts and the projection allowance on the join's live budget. | 682–691 | live |
| 3 | **Re-open the projection** (`WitnessProjection::close_bounded`). It checks each of the 733 copied members' compact shape. Admission already closed it once, in `stage_batch`. | 693–711 | optional |
| 4 | **Discovery** of the captured side (`streaming::discover_side`). It skips copied documents, so it discovers the 45 that settle. | 737–743 | optional, then main |
| 5 | Snapshot the budget, rows and ledger, and swap in an empty document cache and proof memo. | 744–752 | – |
| 6 | **Dry classification.** `eligibility_and_settlement` runs with `ctx.preflight` set. It is the whole fused walk: every native document, copies included, with eligibility, settlement and coverage for the 45. `emit` charges each row but writes none. It still writes `w_docs`. | 753–759 | optional |
| 7 | Restore the cache and memo. A `None` result (a document with claims was not eligible) is a miss. | 763–767 | – |
| 8 | **Discovery comparison** (`FrozenPartition::discovery_matches_charged`). For each document that isn't copied, it compares the witness's original terms with the current terms (definitions, methods, presence, information counts), read from the stage and from `w_docs`. A change outside the frozen partition is a miss. | 768–784 | optional |
| 9 | Reserve the projection's repeat work, and check the total optional work. | 785–800 | optional |
| 10 | Charge discovery to the main budget, restore the rows and ledger to their state after discovery, and `DELETE FROM w_docs`. | 829–838 | main |
| 11 | Start the optional read-plan recording. | 839 | – |
| 12 | **Real settlement.** The same walk as step 6, with `preflight` off, so it writes the `out_*` rows. A `None` now is a hard error ("preflighted eligibility changed"). | 840–846 | main |
| 13 | `closure()`, the report, and the seal with the recorded read plan. | 849–875 | main |

A miss at steps 3–9 returns `Ok(None)`. `warm::fallback` then resumes ordinary admission, and
`join_staged_using` runs the ordinary join. That join starts with `reset_for_destination`,
which deletes every `JOIN_TABLES` table (`w_docs` and all the `out_*` tables among them).

## 2. What the dry and real passes repeat

Steps 6 and 12 are the same function, `StagedJoin::eligibility_and_settlement`
(`staged.rs` 2283–2334), over the same documents, with the same inputs. Each pass does
all of this:

- the `UNLISTED_CLAIM_DOCUMENT_SQL` check and `producer_documents_unchanged()`;
- the walk over every native document (1,231 in this run);
- for each copied document, `copy_record` (a join and a JSON decode) and `copied_document`
  (a `w_docs` row and a tally);
- for each of the 45: `eligibility_document` (exclusion, unchanged check, claim load,
  `join_document` against the global context, `classify`, a `w_docs` row), then
  `document_flags`, `settle_document` (validation and every output row) and
  `document_coverage`;
- every keyed projection read for inherited contributions. The projection keeps no memo,
  so each read is a fresh SQL lookup on `index.db`;
- native document groups and proof rows. Step 5 gives the dry pass its own cache and memo,
  so the real pass loads them all again.

What differs: the dry pass writes no `out_*` row, records no reads, and skips the
test-support settlement hooks. Its row charges and budget use are rolled back at step 10.
So **all** of the dry pass's work is repeated, apart from the row inserts and the read
recording.

The dry pass exists to put two checks before the first `out_*` write: the fused eligibility
assumption, and the discovery comparison of step 8, which reads the `w_docs` rows that
classification writes. The comment at `warm.rs` 627 states the rule: "It cannot write an
`out_*` row until the exact classification trajectory, live bounds and repeat work have fit."

## 3. Where the 10 s goes: an estimate, to be confirmed

The cold FULL run on the same checkout settled 778 documents in 45.4 s (`eligibility and
settlement`) and discovered them in 8.6 s. That is about **58 ms** to settle a document and
**11 ms** to discover one. The admission markers show a projection close takes about
**0.12 s** (the gap between the `partition` and `range preflight` markers, which is the
identical close in `stage_batch`).

| Step | Estimate | Basis |
|---|---:|---|
| 3, projection re-open | about 0.1 s | the identical close in admission |
| 4, discovery | about 0.5 s | 45 × 11 ms |
| 6, dry classification | 2–4.5 s | 45 × 58 ms at the cold rate, up to half the unexplained remainder |
| 8, discovery comparison | unknown | for each of the 45, it scans all of `g_methods` (`NOT INDEXED`) |
| 12, real settlement | 2.6–4.5 s | the same walk, plus the writes |
| 13, closure and report | small | over the 45 documents' rows only |

At the cold rate, steps 3–13 explain only 5–6 s of the 10.09 s. So either settlement is
slower on the warm path, where keyed projection reads replace the stage's local tables, or
the comparison or the copy walk costs more than expected. That is why the markers come first
(§5).

## 4. Proposal

### Phase 1: settle once, check after, discard on a miss

Merge steps 6 and 12 into one pass that writes its rows. Run the checks that the dry pass
put first after it, before the seal:

1. Steps 1–5 as today. Snapshot the main budget, the rows and the ledger after discovery,
   as step 10 does today.
2. Start the read-plan recording.
3. **One settlement pass:** `eligibility_and_settlement` with `preflight` off, charged to
   the **optional** budget. It no longer needs halving for a repeat, so it gets all of
   `OPTIONAL_WORK` that planning left.
4. A `None` result is a miss, as at step 7 today.
5. **The discovery comparison** (step 8), unchanged. Pause the recording while it runs, so
   the recorded read plan stays exactly what settlement read.
6. **The total optional-work check** (step 9), without the repeat term.
7. The injected test fallback moves here: it fires after settlement and before the seal.
8. **On a hit:** charge the settlement work to the main budget (today's step 12 charges the
   main budget directly), then closure, report and seal, as today.
9. **On a miss** at 3–7: drop the recording, restore the budget, rows and ledger to the
   snapshot from item 1, record the miss reason, and return `Ok(None)`. `warm::fallback`
   then clears the copy mask and marks every inherited document affected (`clear_copies`),
   and the ordinary join's `reset_for_destination` deletes every `JOIN_TABLES` table. Both
   already happen on every miss today.

Removed: the cache and memo swap (step 5), `reserve_repeat`, the repeat term, the
`DELETE FROM w_docs`, and the "preflighted eligibility changed" hard error, which has nothing
left to compare against. The `ctx.preflight` flag goes too, unless another caller keeps it.

**Why it stays sound.** The dry pass guards *publication*, not the stage. Nothing that one
settlement pass writes is visible outside the operation's private stage until `JoinedBatch::seal`,
and the publication CAS comes later still. Every check still runs before the seal:

| Guard | Today | Phase 1 |
|---|---|---|
| Fused eligibility: no document with claims is ineligible | dry pass, before any write | the one pass; `None` is a miss |
| Discovery stays inside the frozen partition | after the dry pass, before any write | after the pass, before the seal |
| Optional work within `OPTIONAL_WORK` | before any write, with the repeat | before the seal, without the repeat |
| Projection allowance, keyed reads, typed optional corruption | both passes | the one pass |
| Copy guards, freshness and affectedness (#1656, #1669 rules 3 and 5) | partition and admission, unchanged | unchanged |
| Affected flags are monotone; only a successful CAS promotes them | publication, unchanged | unchanged |
| FULL equality is the oracle | harness, unchanged | unchanged |

- **The copy mask** is consumed by the one pass, as by today's real pass. If the comparison
  then finds that discovery escaped the partition, every row from the pass is discarded,
  and the ordinary join settles every inherited document. That is today's outcome for the
  same miss.
- **Affected flags** are never written by the settlement walk, and the partition only adds
  to `delta_affected`. On a miss, `clear_copies` marks every inherited document affected, as
  today. No flag moves backwards.
- **Rows written before a miss** are never read: the ordinary join deletes them first, and
  takes a new attempt nonce, so no earlier `JoinedBatch` can match.
- **"Optional work must not fail an import that fits the ordinary path"** (#1669). The
  settlement work is charged to the optional budget until the seal, and a miss restores the
  main budget and ledger to the snapshot. That is the same accounting the dry pass has today.
  Live reservations are released for each document, and the peak is unchanged: the projection
  and receipts, plus the larger of one document's settlement and the comparison allowance.
- **Stage size after a miss.** The stage is journal-free, so deleted rows leave free pages,
  and the file does not shrink. The operation's staging and growth limits measure file size.
  The ordinary join then settles a superset of the same documents and writes into those
  free pages first. So the peak is no larger than the ordinary join's own, apart from B-tree
  fragmentation. A test checks this under a tight staging limit (§8).

**Rejected alternatives:**

- *A classification-only dry pass* (eligibility without `settle_document`). It saves less,
  and a keyed projection miss inside `settle_document` would still come after writes. So it
  needs Phase 1's discard path anyway.
- *Buffering the dry pass's outcomes and writing them later.* That needs a second bounded
  write plan in memory, which #1669 rules out ("not a second whole decoded database or
  optional disk spill").
- *A stage savepoint around the pass.* The stage runs with `journal_mode=OFF`, so it can't
  roll back. Discarding through `reset_for_destination` is the mechanism the code already
  relies on.

### Phase 2: only if the markers show the cost

These are measured first, and built only if a marker shows they matter:

- **(2a) A memo for keyed projection reads**, shared across the documents of one pass and
  bounded like `ProofMemo` (16,384 entries, charged to the projection's live allowance).
  The 45 documents are likely to read many of the same inherited symbols. Cached results
  come from one validated, published witness snapshot, read in one transaction, so a memo
  adds no trust beyond #261's.
- **(2b) An owner index for the comparison's method walk.** `current_terms` scans all of
  `g_methods` for each document. A scratch index on `(side, owner_doc, ord)`, built once
  per comparison, makes it linear.
- **Not proposed: skipping the projection re-open.** It costs about 0.1 s, and the join's
  close runs in a new read transaction, so it re-proves membership at the join's own
  snapshot.

### Phase 3: outside this note

At the cold settlement rate, even one pass over 45 documents is about 2.6 s. That is more
than the import target leaves for the join (§6). Two more levers each need their own design:

- **The precision of the affected set.** 44 documents were materialized and settled, but
  only 7 new payloads were written. If most of the 44 settle to payloads identical to their
  head tuples, rule 5's terms are coarser than what those documents read. For example, a
  method term carries the whole declaration, so shifting a line changes the term for every
  method below it. Making the terms finer is a soundness question for #1669 rule 5, so it
  gets its own note, and evidence from the §5 publish marker.
- **The 1.72 s source inventory pass** in `stage_batch` (#1780 step 3).

## 5. Trace markers, first and alone

The first PR adds markers only, with no change in behaviour. It reuses the existing opt-in
`semantic_import_phase` markers (`TRELLIS_INDEX_DIAGNOSTICS=1`, `JoinCtx::pass`, scope
`join`). Markers go through the bounded, non-blocking writer, so they never write on the
publication thread and can't block the loop. A full channel only counts a lost marker.

| Marker (scope `join`) | Ends after |
|---|---|
| `warm load` | step 2 |
| `warm projection` | step 3 |
| `warm discovery` | step 4 |
| `warm dry classification` | step 7 |
| `warm discovery comparison` | step 8 |
| `warm settlement` | step 12 |
| `warm closure` | `closure()` |
| `warm report` | the seal |

There is also one summary marker per walk, `semantic_import_walk`, with `pass=dry|real` and
these counts and microsecond totals:

- copied documents and the time in `copy_record` and `copied_document`;
- documents classified and the time in `eligibility_document`;
- documents settled and the time in `settle_document`;
- the time in `document_coverage`;
- keyed projection reads, and the time spent in them.

The publish phase adds one `delta_settled_outcomes` marker: the documents settled, the new
payloads, and the documents whose payload equals their head tuple. That count is the evidence
for Phase 3.

That is 11 markers per import, well under the 256-message channel. The first timed run
under the #1669 timing rules (§6) decides Phase 1's expected saving and which Phase 2 items
to build. If the dry pass turns out to be well under 2 s, this note is revised before
Phase 1 is built.

## 6. Expected savings

Estimates, from §3's rates. The markers replace them.

| Phase | Import | Join | Reasoning |
|---|---:|---:|---|
| Today | 15.0 s | 10.1 s | measured |
| After Phase 1 | about 10.5–12 s | about 5.5–7 s | the dry pass is 40–50% of the two passes, since it repeats everything but the row writes |
| After Phase 2 | about 9.5–11 s | about 4.5–6 s | only if 2a or 2b shows up in the markers |
| After Phase 3 and the source pass | about 5 s | about 1.5 s | about 7 documents settled instead of 45; the source pass down to about 0.3 s |

The import target leaves the join about **1.3 s** while `stage_batch` (3.0 s) and publish
(1.7 s) stay as they are, and about 2.7 s once the source pass is down to about 0.3 s. **Phase 1 alone won't meet #1780's acceptance.** It removes the
largest single waste with the least risk. Edit-to-done is the import plus about 3.7 s, so
the 12 s target needs an import of at most about 8.3 s: Phase 1 and 2 might reach it, and
the 6 s import target needs Phase 3.

## 7. Contract

No contract change is needed.

- #1656 and #1669 (rules 3 and 5, the copy guards, monotone affected flags, one atomic
  publication with CAS, FULL equality as the oracle) are unchanged.
- The #1669 index amendment's optional-work rules are kept: optional work never fails an
  ordinary-fit import, limits are cumulative and fallback doesn't reset them, live buffers
  stay charged, and no second decoded database or disk spill is added.
- "Classification before the first `out_*` write" appears in code comments and the #1669
  plan, not in a ratified rule. §9 asks the owner to confirm that.

## 8. Tests and acceptance

**Tests for Phase 1**, deterministic and at fixture size:

- each miss path now comes after writes: broken fused eligibility, discovery outside the
  partition, an exhausted projection allowance, an unavailable keyed materialization, the
  injected fallback. For each:
  - the fallback's published evidence equals FULL;
  - every `JOIN_TABLES` table is reset;
  - the main budget, rows and ledger after the miss equal the snapshot plus discovery, as
    today;
- the tests that pin "injected pre-settlement fallback" are rewritten for the new point
  (§4, item 7);
- the hit path's published evidence equals FULL, and its recorded read plan equals today's
  on the warm fixtures;
- a miss after settlement under a tight staging limit, which the ordinary join alone fits:
  the import succeeds.

**Acceptance** is #1780's, unchanged:

- at most 6 s import and at most 12 s edit-to-done on the same real-root benchmark;
- measured under the #1669 timing rules: one large lease per run, a quiet-gated timed
  window, a private HOME;
- real-root FULL equality and four-producer strict equality still pass.

Phases 1 and 2 report their timings against that bar, without claiming it.

## 9. Owner decisions

1. **Settle once, then check.** Is "no `out_*` row before classification" a design choice of
   the #1669 plan (this note assumes so), or a ruling? Phase 1 writes the stage's rows before
   the discovery comparison and discards them on a miss. Nothing reaches publication before
   every check.
2. **Staging #1780's acceptance.** Phase 1, and Phase 2 if the markers support it, are
   expected to reach about 10–11 s import and about 14 s edit-to-done, not 6 s and 12 s. The
   rest needs Phase 3: the affected-set precision, which is a soundness change to #1669 rule
   5's terms and gets its own note, and the source pass. Should #1780 stay open across all
   three, with each PR "Part of #1780"?
