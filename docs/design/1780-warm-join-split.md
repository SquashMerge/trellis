# Design note: one settlement pass for the warm delta join (#1780)

**Status: revised after Prime's review. The markers-only PR (§5) is clear; Phase 1 is on
hold until this revision is cleared.** By the owner's rule of 2026-12-19, performance work on
a soundness-critical path gets a short design note, reviewed before any code. This note
proposes no contract change (§7). It asks the owner one question (§9).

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

### Phase 1: settle once, check after, and reclaim the stage on a miss

**Review status.** Prime cleared the markers-only PR (§5) and put Phase 1 on hold
([review](https://github.com/SquashMerge/trellis/pull/1784#issuecomment-7871439943)). There is
no ratified rule against a private `out_*` write before classification: the ordinary fused
walk already writes before it knows whether the whole walk is eligible. But the resource and
failure properties the dry pass protects still bind. This section is revised to prove them.

**The gap in the first draft.** On a miss, `join_staged` calls `warm::fallback`, which
resumes mandatory admission, *before* `join_staged_using` calls `reset_for_destination`. So
replay's separate raw artifact files and staged rows would sit on top of the speculative
output. Deleting rows doesn't help: the stage runs with `journal_mode=OFF` and no
auto-vacuum, so its file never shrinks, and `StageBudget::check` measures physical file
lengths. Reusing free pages later is not a bound on replay, which writes separate files.
Without the dry pass, a late miss could fail an import that the ordinary path fits.

#### 1a. Physical reclaim, so the miss leaves no residue

The stage database is created with `PRAGMA auto_vacuum=INCREMENTAL`, set before its first
table, as SQLite requires. On a miss, and **before** `warm::fallback`, the attempt:

1. deletes every `JOIN_TABLES` table with an unqualified `DELETE FROM`. SQLite then frees
   each table's pages, and its indexes' pages, apart from the root pages;
2. runs `PRAGMA incremental_vacuum`, which moves live pages off the file's tail and truncates
   it;
3. checks `PRAGMA freelist_count` = 0, and that the stage file is no longer than at the
   attempt's start. That length is recorded after step 1's `reset_for_destination`, when
   every join table is already empty.

The pass writes only to `JOIN_TABLES` (`w_docs` and the `out_*` tables), and creates no file
under the stage directory. So after step 3, the stage's physical size is at most what it was
before the attempt wrote anything. Replay then starts from the same headroom the ordinary
path had.

- **Checked on SQLite 3.53.1** with a journal-free database: 10.3 MB grew to 54.3 MB with
  speculative rows. After deleting those rows and running `incremental_vacuum`, it was back
  to exactly 10,301,440 bytes with an empty freelist. Without auto-vacuum it stayed at
  54.2 MB.
- **Cost on other paths.** Auto-vacuum maintains pointer-map pages on every page
  allocation. The slice measures cold FULL import time and stage size with and without it,
  at one large lease each. If either grows by more than 2%, it is enabled only for stages
  that can attempt a warm join. Any other stage keeps the two-pass path (1b).
- **The miss path's cost.** `incremental_vacuum` moves only the pages behind the freed
  region. The attempt's own pages are the newest, so they are at the tail. It is bounded by
  the stage's size, and runs only on a miss.

#### 1b. The prewrite headroom check

Before the first speculative write, the attempt takes the single-pass path only when all of
these hold. Otherwise it runs today's dry and real passes, unchanged.

- **Reclaim is available:** the stage was created with incremental auto-vacuum.
- **The speculative growth fits under the hard limits.** The headroom *H* is the smaller of
  the staging limit minus the stage tree's bytes, and the growth limit minus the operation's
  current growth, both measured as `StageBudget::check` measures them. The pass meters its
  own growth (page count times page size, since the pass began) and stops with an optional
  miss at *G* = *H* − 2 × the stage's page size. A hard staging or growth error therefore
  never fires inside the pass.
- **The live peak fits** (1d).

#### 1c. Failure order: typed errors are never hidden

A writing pass changes how an optional miss can mask a fault. The rules:

1. **Release first.** The pass runs in a unit whose `RELEASE` result is checked before the
   pass's own error is classified. If the release fails, that storage error is returned,
   whatever the pass returned. Today's `in_transaction` returns the pass error first, so the
   pass gets a strict variant.
2. **Only optional failures are misses.** A miss is a `WitnessFallback`, an `InvalidWitness`,
   an optional-budget limit, or the 1b growth stop. Cancellation, storage errors, core
   corruption and the required budget's limits keep their typed paths, as today.
3. **Recovery errors win.** If the delete, `incremental_vacuum` or the size check in 1a
   fails, the attempt returns that typed error (storage, or an internal `stage reclaim
   incomplete`), never `Ok(None)`. Replay starts only on a stage proved reusable.
4. **Optional corruption** found during the pass schedules the existing deferred re-index
   (#261) after the required work is fenced, as today.

#### 1d. Work, accounting and live memory

| Quantity | On a miss | On a hit |
|---|---|---|
| Row attempts and the ledger for this attempt | restored to the snapshot taken after discovery | kept |
| Main lookup budget | not touched | settlement work charged after a check on a copy that it fits, before the seal; if it doesn't fit, the typed `LimitExceeded` of the ordinary path |
| Cumulative optional work (`optional_lookup_steps`, projection work, inherited reads) | settlement work added, never reset | as today |
| Required admission work and receipts | unchanged; replay continues from them | unchanged |
| Physical growth | reclaimed and verified (1a); the operation's growth baseline is unchanged | kept, under 1b's bound |
| Live reservations | released with the attempt | as today |

**The read plan is live during the comparison.** Recording stops before the discovery
comparison, but the recorded plan stays in memory until the seal. So the comparison reserves,
on the join's live budget and all at once:

- the receipts;
- the projection allowance;
- the comparison allowance;
- the read plan's current bytes, which are at most its own limit.

If that reservation fails, it is an optional miss, followed by 1a. Settlement's own peak is
unchanged: the receipts, the projection, one document's settlement, and the growing read
plan, as in today's real pass.

#### 1e. The sequence

1. Steps 1–5 of §1, as today. Record the stage length and the snapshot of rows, ledger and
   budget. Run the 1b check, or else take the two-pass path.
2. Start the read-plan recording.
3. **One settlement pass**, in a strict unit (1c), charged to the optional budget, with
   growth stopped at *G*. A `None` result is a miss.
4. Stop the recording. Reserve the comparison's live set (1d). Run the discovery comparison,
   then the total optional-work check, without the repeat term. The injected test fallback
   fires here.
5. **On a hit:** check the main-budget charge on a copy, commit it, then closure, report and
   seal.
6. **On a miss:** drop the plan, restore the rows, ledger and budget, add the optional work,
   reclaim (1a), and return `Ok(None)`. `warm::fallback` and the ordinary join run as today.

**Why the publication guards hold.** Nothing from the pass is visible outside the
operation's private stage until `JoinedBatch::seal`, and the publication CAS comes later
still. Every check still runs before the seal:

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
  then finds that discovery escaped the partition, every row from the pass is reclaimed, and
  the ordinary join settles every inherited document. That is today's outcome for the same
  miss.
- **Affected flags** are never written by the settlement walk, and the partition only adds
  to `delta_affected`. On a miss, `clear_copies` marks every inherited document affected, as
  today. No flag moves backwards.
- **Rows written before a miss** are gone before replay, and the ordinary join takes a new
  attempt nonce, so no earlier `JoinedBatch` can match.

**Rejected alternatives:**

- *A classification-only dry pass* (eligibility without `settle_document`). It saves less,
  and a keyed projection miss inside `settle_document` would still come after writes. So it
  needs the same reclaim anyway.
- *Buffering outcomes, or writing to a separate speculative file.* That is a second decoded
  store or an optional disk spill, which #1669 rules out.
- *Logical deletes alone.* They don't shrink the journal-free file (see above).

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
  stay charged, and no second decoded database or disk spill is added. 1a–1d are how Phase 1
  keeps the first of these once the pass writes.
- No ratified rule orders the first private `out_*` write. Prime's review confirmed that it
  is a design choice of the warm path.
- The stage's auto-vacuum setting is a change to disposable derived state. Under T06 that
  needs no migration.

## 8. Tests and acceptance

**Tests for Phase 1**, deterministic and at fixture size:

- **Each miss after writes:** broken fused eligibility, discovery outside the partition, an
  exhausted projection allowance, an unavailable keyed materialization, the 1b growth stop,
  a failed comparison reservation, and the injected fallback. For each:
  - the fallback's published evidence equals FULL;
  - every `JOIN_TABLES` table is empty;
  - the stage file is no longer than at the attempt's start, with an empty freelist;
  - the rows, ledger and main budget equal the snapshot, and the optional work includes the
    pass.
- **A late miss under a tight limit,** with a fallback that must stage a separate base
  artifact file. Its staging and growth limits are set so that an ordinary-only control at
  the same limits just fits. Both succeed, with equal published evidence.
- **The headroom check:** with *H* below the pass's needs, the import takes the two-pass
  path. With a stage created without auto-vacuum, it does too.
- **Failure order, with fault injection:**
  - a failed `RELEASE` after an optional miss returns the storage error;
  - a failed delete, `incremental_vacuum` or size check returns its typed error, and replay
    never starts;
  - cancellation during the pass returns `Cancelled`;
  - core corruption during the pass keeps its typed error.
- **The main budget:** a settlement charge that doesn't fit gives the ordinary path's
  `LimitExceeded` before the seal, and a miss leaves the budget unchanged.
- **The live set at the comparison:** with the read plan near its limit, the combined
  reservation is charged, and a reservation that fails is a miss.
- **The rewritten tests:** those that pin "injected pre-settlement fallback" move to the new
  point (1e, item 4).
- **The hit path:** its published evidence equals FULL, and its recorded read plan equals
  today's on the warm fixtures.
- **Cold-path cost:** cold FULL import time and stage size, with and without auto-vacuum
  (1a).

**Acceptance** is #1780's, unchanged:

- at most 6 s import and at most 12 s edit-to-done on the same real-root benchmark;
- measured under the #1669 timing rules: one large lease per run, a quiet-gated timed
  window, a private HOME;
- real-root FULL equality and four-producer strict equality still pass.

Phases 1 and 2 report their timings against that bar, without claiming it.

## 9. Owner decisions

1. **Staging #1780's acceptance.** Phase 1, and Phase 2 if the markers support it, are
   expected to reach about 10–11 s import and about 14 s edit-to-done, not 6 s and 12 s. The
   rest needs Phase 3: the affected-set precision, which is a soundness change to #1669 rule
   5's terms and gets its own note, and the source pass. Should #1780 stay open across all
   three, with each PR "Part of #1780"?

The first draft's question, whether the ordering was a ruling, is answered: it isn't (§7).
