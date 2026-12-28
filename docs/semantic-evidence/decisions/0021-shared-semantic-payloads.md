# Decision 0021: shared semantic payloads, revision-scoped validity

- **Status:** accepted design (owner, 2026-11-08); ratified on merge. The owner accepted every recommendation of the [#680](https://github.com/SquashMerge/trellis/issues/680) design note, D1–D8, on 2026-11-08. Implementation follows in separate reviewed work (see [Implementation impact](#implementation-impact)).
- **Amended:** D1 and D4, 2026-11-21 (owner decision, [#1279](https://github.com/SquashMerge/trellis/issues/1279), option A): the "unchanged since capture" demotion of a method call is applied at read time. See the amendment notes under items 1 and 4.
- **Amended:** atomicity and GC, 2026-11-27 (owner ruling, [#995](https://github.com/SquashMerge/trellis/issues/995), option C2): a batch import commits its payloads and raw batch before the transaction that names them, and unnamed pre-written rows are collected. See the amendment note after item 8.
- **Amends:**
  - [Decision 0003](0003-per-document-occurrence-ids.md) item 5: storage may share a validated semantic payload across revisions; validity stays revision-scoped (item 1 below).
  - [contract v1](../contract-v1.md): the "never crosses revisions" paragraph of [Basis and freshness](../contract-v1.md#basis-and-freshness), the #669 copy rule in [Native-first publication](../contract-v1.md#native-first-publication-and-older-basis-reads-620), and the new [Shared semantic payloads (#680)](../contract-v1.md#shared-semantic-payloads-680) section.
  - [Local topology](../../local-topology.md): T06 [shared semantic payloads](../../local-topology.md#shared-semantic-payloads-680) (storage, schema, GC).
  - Decision 0006, the MCP read-only pilot contract, `toolVersion`, wire shapes, the publication-rejoin vectors and corpora are unchanged (item 2).
- **Compatibility:** none (pre-release). Index schema 43 (42 introduced payloads; 43, #863, owner ratified 2026-11-11); older indexes are recreated, never migrated (item 8). Retained producer inputs survive the rebuild (#632) and are re-imported automatically. Durable state is untouched.

> **Summary (not part of the contract).** Stores validated semantic facts once per unchanged file and shares them across index revisions instead of copying rows on every edit.
> - Shared facts count for a revision only if that revision's own record names them. They are reused only when every input matches, and never when incomplete.
> - Later amendments apply; they are linked at the rule or written into the page.
> The rules below win.

## Problem

Under the #669 copy rule, every semantic catch-up S writes every unchanged document's validated tuple into the new revision again, re-keyed to the destination. A one-line edit therefore rewrites the whole semantic corpus, about 3.0 M rows for 651 tuples on the Trellis checkout, and each revision that retention holds keeps its own copy: 2,371 coverage rows served 683 distinct `(producer, document version)` pairs on the live index, a 3.5× duplication (#680 note, §1). Native evidence has had the opposite model since Decision 0003 item 9: content-addressed document versions and a per-revision manifest.

The #620 payload experiment keyed reuse on the settled output, so every document still paid for witness, rejoin and validation before reuse could be decided, and it bound the native revision into the key, which ruled out sharing across native edits. This decision keys reuse on inputs known before any work and stores rows revision-neutrally.

## Decision

1. **Shared storage, revision-scoped validity (D1).** Storage may hold one validated semantic payload, the settled facts of one `(producer, document)` tuple, and let several revisions name it.
   - Each revision keeps its own coverage manifest row per `(revision, producer, language, path)`, with `requested`, `selected` and `state`. Only that row makes a payload part of a revision.
   - A payload is written once, after the same validation as today, and never updated.
   - **Validity is not shared.** Decision 0003 item 5 still holds for every read: a semantic record, binding or join is valid only at the revision whose manifest names it, projected as that revision's evidence. A payload's presence under r1 never makes it valid at r2; only r2's own manifest row does, and that row is written only by a publication that has established reuse is correct for r2 (item 4).
   - The revision-relative fields, which the #669 copy re-keys today, are not stored. Every read at revision r projects them through one shared projection function, as Decision 0016 does for graph rows: the native revision named by coverage, references, join anchors and internal targets is read as r's native revision; rejoined provenance IDs follow item 2; freshness follows item 3. This set is exactly the set the copy re-keys today, no more.
   - This is the semantic analogue of Decision 0003 item 6 for native records: a pinned read of r2 projects a reused payload **as r2 evidence**.
   - *Amendment, 2026-11-21 (owner, #1279).* The projection also yields one more field: the `dispatch` of a capture-bound call. A batch-written payload keeps a `direct` call whose declared target is a `method` of another document D as the settlement makes it while D is unchanged since the batch's capture, and marks it capture-bound with D's content hash at the capture. A read at r returns `unknown` for it while D's content hash at r differs from that hash, which is the #557 demotion a settlement at r would apply, and `direct` otherwise. The projection reads one hash per distinct D per read. No other field is added, wire bytes are unchanged, and a completed S still equals FULL for every reader. The marker is index schema 45, recreated like schema 42 and 43 (item 8).
   - *Amended by [#2016: a call to a `const` that holds a function](../../amendments/contract-v1/2016-const-functions.md): a cross-file `direct` call to such a `const` is treated like one to a `method` here.*
2. **Rejoined provenance IDs are derived at read time (D2).** A payload stores a rejoined provenance's raw `derivedFrom` ID and kind; a read at r computes the destination ID with the existing derivation from the raw ID, r's native revision and the kind. The wire bytes equal today's copy output, so the publication-rejoin vectors, corpora, MCP smoke and golden payloads are unchanged.
3. **Freshness is per revision, stored at publication (D3).** Freshness is stored per `(revision, tuple, basis)` beside the manifest row, written by the publication that names the payload, under the settlement's existing rule. It is not derived at read, so the #650 re-admission `fresh` exception, which depends on the publication path, is kept.
4. **Reuse by input key, within the selected batch (D4).** A publication reuses a payload only when its input key matches: the semantic producer identity (ID, version, executable hash), the selected raw batch (descriptor digest and captured revision), the document's version, the dependency term of each recorded projection dependency (owner ruling 2026-11-09, "We should make using the witness part of 680": for dependency D, its presence at the publishing revision; for each syntax ID of D that the payload's rows target, the declaration status the settlement reads (none, or named, name matches, method); and, only when the payload binds a call to a method of D or one of its symbols declares in D (#863, owner ratified 2026-11-11), whether D's content hash equals its hash at the capture; the payload's own document keeps its version), and the join-inputs digest (the hash of the build's join and settle source modules, listed in `build/semantic_join_inputs.rs`, with the join limits; owner ruling 2026-11-09, so a build that changes join output without a schema bump reuses no payload an older build wrote). Settlement reads nothing else of a dependency, so equal terms mean an equal settled tuple. A symbol declaration in D enters through the destination row's discovery, which keeps it only while D is unchanged since the capture. It needs D's own symbol information in another artifact of the batch, because symbol keys are unique per artifact (#863). A document is pending for a changed dependency only when that dependency's term at the new revision differs from the one its basis payload recorded, or when computing it would exceed its bound; a payload with no reuse key records no term, so any change to the dependency makes it pending. Equal keys mean an equal settled tuple. Reuse is limited to the selected raw batch. Cross-batch reuse, where a fresh producer run reuses documents whose raw claims and resolutions are unchanged, is deferred to a separate owner decision after measurement.
   - *Amendment, 2026-11-21 (owner, #1279).* The "D's content hash equals its hash at the capture" part of a dependency term is kept only when one of the payload's symbols declares in D (#863). A call bound to a method of D no longer enters it, because item 1 applies that call's #557 demotion at read time. Presence and the declaration status of each targeted syntax ID, method included, stay in the term, so an edit that changes a targeted declaration still makes the dependent pending. A first edit of D after the capture, a later edit or a revert to the captured bytes therefore leaves such a dependent's term, and so its payload, unchanged; until S completes, the dependent is older-basis evidence of its basis revision, like any other dependent with an equal term.
   - *Amended by [#1416: reuse within a delta](../../amendments/0021-shared-semantic-payloads/1416-delta-reuse.md): a delta's inherited documents reuse their base batch's payloads.*
5. **Restored versions are reused (D5).** A document restored to an earlier version whose payload a retained revision still names is a hit, like any other equal key.
6. **Omitted associations are never reused (D6).** A payload that omitted associations for an absent target is not reused, as the #669 copy does not copy it today. It takes the validated path.
7. **The time target is reported, not gated (D7).** The design targets are T1, a median S of 3 s or less for body and comment edits; T2, an S writes only the changed and dependent tuples' rows plus one manifest row per document; T3, with 3 or more retained revisions, semantic tuple bytes are at most 1.3× one revision's. Under the perf ruling a missed T1 is reported, not blocking. Acceptance blocks only if S is slower than the baseline below or T2 fails. The FULL `Cargo.toml` catch-up is a non-goal.
8. **Schema 42, recreated (D8); schema 43 records which targets are symbol declarations (#863, owner ratified 2026-11-11), also recreated.** The schema change is disposable derived state. Older indexes are recreated, never migrated (#253 GC old-schema ruling).

A payload that no retained manifest row names is collected like an unreferenced document version (local topology T06).

*Amendment, 2026-11-27 (owner, #995, option C2).* A payload is part of a revision only through that revision's manifest row (item 1), and a raw batch only through its selection, so neither needs to commit in the transaction that names it. A batch import writes them first, in short transactions inside its publication permit, and then publishes the manifest and freshness rows, the selection, the revision rows and the pin in one transaction under the exact-head CAS. That transaction is still the only publication point: no reader sees part of the import. A crash, a failed publishing transaction or a lost CAS leaves unnamed payloads and, for a batch nothing selected, an unselected raw batch. Once no revision release is due, a maintenance unit collects every payload no manifest row names and no release journals, whether or not its batch is selected, and every unselected raw batch (local topology T06, *Unpublished rows*). An import whose artifact an unselected batch holds collects that batch first, inside its own permit. A retry writes them again, or reuses a complete payload its input key names, since each pre-write transaction commits whole payloads and whole captures. Validation, reuse keys, wire bytes and the #669 S = FULL oracle are unchanged.

The #669 rule that a completed S equals a from-scratch FULL is unchanged and remains the oracle for wrong reuse.

## Baseline measurement

Slice 1 of #680 confirmed the note's baseline on main `a3a729e9` (2026-11-09) with the 2026-11-05 dogfood harness, on a scratch copy and an owned daemon, never the live daemon. The method and raw outputs are in the owner's evidence archive, `trellis-evidence/680-660-design/measure/RESULTS.md`. The load average was about 5, lower than on 2026-11-05.

| Quantity | Value |
|---|---|
| S catch-up, first edit after start (median of 3) | 25.4 s |
| S catch-up, later body and comment edits (medians) | 5.8–7.1 s |
| S catch-up, `Cargo.toml` FULL (1 run) | 103.2 s |
| S commit segment (#669 copy, write and commit), later edits | 5.4–6.7 s, about 80–90 % of S |
| Semantic tuple rows written per one-line edit | ≈0.91 M rows, every one of 651 tuples (T2 baseline) |
| Coverage rows with facts against distinct `(producer, document version)`, after five edits | 1,996 / 537 = 3.72× across 7 retained revisions |
| Semantic tuple bytes, after imports and after five edits | 1.52 GB and 2.92 GB |

The commit segment's share is well above the note's 40 % re-scope threshold, so slice 1 proceeds as designed.

The measurement also found that an edit's S revision holds about 32 % of the provenance rows of the import or FULL revision for the same 651 tuples (280 k against 864 k). This must be explained against the S-equals-FULL oracle before slice 1 relies on that oracle.

## Consequences

- Rows written per S become O(changed and dependent payload rows plus documents), and retained revisions share payloads, so disk use approaches one revision plus the changed documents. Decision 0006's policy and the "head plus at most 2P full revisions" bound are unchanged.
- A corrupt shared payload affects every revision that names it. Reading it is the read path's typed integrity failure and schedules a re-index (#261), as today.
- An incomplete key is a correctness defect, not a T00 attacker. It is guarded by the S-equals-FULL oracle, property tests over edit, revert, dependency-edit and target-reappearance sequences, and item 6.
- The extractor hash and native producer version are unchanged: no native re-extraction or occurrence-ID change follows.

## Implementation impact

None of this is done by this docs change:

- `src/store.rs`: schema 42, `semantic_payloads`, fact tables keyed by payload, coverage manifest rows naming a payload, per-basis freshness rows, payload GC.
- `src/store/native_first/copy.rs` and `src/store/native_first.rs`: S reuse by key in place of the row copy; a same-native publication copies manifest rows only.
- `src/semantic_import.rs`: rejoined provenance IDs derived at read; projection dependencies record each dependency's term and targeted syntax IDs.
- Readers: fact joins move from `tuple_id` to the payload, through the shared projection function.
