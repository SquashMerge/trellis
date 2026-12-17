# Design: resident rust-analyzer call-ness and reference paging (#1690)

**Status: proposed design for epic 40 phase 2.** Revised after two reviews:
- Prime's design review of #1728
  ([comment](https://github.com/SquashMerge/trellis/pull/1728#issuecomment-7793704141)).
- The owner's rulings of 2026-12-16 and 2026-12-17, recorded
  [below](#owner-rulings-on-this-design-2026-12-1617).

No product code is in this change. It builds on #1684 phase 1
([design](1684-producer-evidence-in-native-gaps.md), merged in #1721). It lists the contract
amendments each slice will propose, but does not write them yet.

## The rulings this design implements

### #1684 owner rulings (2026-12-13)

These are recorded on [#1684](https://github.com/SquashMerge/trellis/issues/1684).

- **(0)** Producer evidence is first-class. Nothing that validates and resolves is dropped.
- **(1)** A macro- or annotation-generated tree binds to one anchor: the trigger's recorded
  native gap in the same document version. Real source ranges keep their range. Generated
  ones carry the anchor range and an origin marker.
- **(2)** Every record states what the producer proved: a call where its data identifies
  one, otherwise a reference.
- **(3)** Source-less generated output is included, with origin `generated`,
  `definitionBody` or `source`.
- **Naming addendum:** no "gap" on public surfaces.

### #1690 scope (owner, 2026-12-13)

Extend the in-tree resident driver (`drivers/rust-analyzer`, #1419) to emit:
- call-ness;
- expansion origin;
- triggers;
- generated members.

The extension is bounded and versioned, and follows #1419's pin and release flow.

### Reference paging (owner, 2026-12-14)

Recorded in [this comment on #1690](https://github.com/SquashMerge/trellis/issues/1690).

Phase 1 returns references in `trellis_incoming_calls`, `trellis_outgoing_calls` and
`trellis_call_graph` as a bounded sample with no continuation. Phase 2 adds a continuation.
Explore already pages them.

### Owner rulings on this design (2026-12-16/17)

Relayed by the supervisor for #1728.

1. **Phase 2 follows the recommendations, as Prime's notes amend them.** The owner's answer
   to all eight questions of the first draft is "accept recommendations", with these
   amendments from Prime:

   | Question | Answer |
   |---|---|
   | (1) Traversal | No traversal of producer calls in the MCP or browser graph. |
   | (2) Generated members | Not findable, and native calls are not bound to them. |
   | (3) Graph continuation | A pinned per-subject standalone handoff (D4), not a graph offset. |
   | (4) Primary range of a generated row | The ratified anchor range. The narrower trigger range is kept separately. A definition-site display is deferred. |
   | (5) Origin values | Ruling 3's three values under `expansion`, with the trigger kind kept separately. A "macro argument" is `source`. |
   | (6) Invalid sidecar | CLI fallback, routed as B2 describes. |
   | (7) Call coverage | Call coverage only with a positive coverage proof (C5), for explicitly scoped reads. Native traversal, counts and labels stay distinct. |
   | (8) Offsets and limits | Both count kept stream rows across all segments. |

   Fallback and row limits stay as designed.
2. **A measurement slice in phase 2.** Measure whether traversing producer calls as tagged
   edges would blow up graph deadlines. This is data collection only; there is no product
   traversal. See [slice 7](#slice-plan).
3. **Owner principle:** "We should be expanding to producer evidence; it's better than native
   evidence." Phase 3 includes the full producer evidence. See the
   [Phase 3 plan](#phase-3-plan-the-full-producer-evidence).

## What exists today

### The driver

`drivers/rust-analyzer` is its own Cargo workspace on `ra_ap_*` 0.0.346.

- It speaks NDJSON protocol `v: 1`.
- It writes one SCIP index to `out/<id>.scip`, in `write_output` in `src/main.rs`.
- The qualification harness (`tools/resident-ra/harness.py`) requires:
  - a full emission byte-identical to `rust-analyzer scip .`;
  - every re-emitted document equal to the CLI's, by bytes or else by admitted evidence.

`emit.rs` is the CLI's loop over `StaticIndex::compute_only`. For each source token,
`StaticIndex` uses `descend_into_macros_exact` to find its definitions. So every SCIP
occurrence has a real source range, and the expanded syntax that decided its definition is
discarded.

### The Trellis side of the protocol

`src/producer/resident_use.rs` handles the protocol:
- `RawReply` is `deny_unknown_fields`.
- `output_path` returns `out/{id}.scip`.
- `check_documents` checks the echoed document hashes.

`run.rs` `drive()` then takes these steps:
1. It bounds the file to 256 MiB.
2. It checks the echo.
3. It moves the file into `<run>/out`.
4. It returns `Driven::Produced`.

The nested-root path is in `run_nested.rs`. An error before step 4 becomes `Used::Fallback`,
and the run uses its batch command, the CLI. After `Used::Produced`, the run calls `publish`,
which writes the batch and enqueues the import. **Staged admission (`artifact_pass`) runs
later, inside the import.**

`batch::write_batch` names the artifact as the only `ArtifactEntry` in
`batch/descriptor.json`. The descriptor is `FORMAT_VERSION` 1 and `deny_unknown_fields`.
Every entry is decoded as SCIP.

### Admission

`semantic_import/join.rs` `join_occurrence` does the following:
1. It tries the exact native reference join.
2. Otherwise, for a non-definition, `store.reference_gap` asks whether the occurrence lies in
   one recorded `reference` gap.
3. If it does, `classify_producer_use` yields `ProducerUse::Reference` or a typed
   `ReferenceSkip`.
4. `join_call` binds a semantic `CallBinding` only to a native `Call`, at an exact callee
   span.

The native `Call` record (contract-v1, measured anchor joins) has an `occ:v2` ID, a required
executable-container owner, an ordinal and an invocation range. `CallBinding.callId` exists
only for an exact compatible join.

In the current tree-sitter grammar, `#[derive(Debug)]` (0..16) and the `pub struct Point;`
it annotates (17..34) are **sibling** nodes. `extract.rs` stores a declaration's own node
range. So an attribute gap is never inside the annotated declaration's range.

### Reads

- **Producer references.** `store/mcp_read.rs` `read_producer_references` reads every
  matching row and sorts them all. Callers are ordered by role and proximity first, then
  path, language, span and target.
- **Fitting.** `mcp/projection.rs` `with_references` fits the longest prefix that fits after
  the native rows, under a reservation.
- **Standalone paging.** #1700's `offset` pages native calls only. Every page repeats the
  same reference sample.
- **Explore** pages one flat stream: native rows, then reference rows.
- **Call graph.** It has no continuation. Under #1701, its expansion stops on a soft
  wall-clock budget.

### Constants on main

| Constant | Value |
|---|---|
| `TOOL_VERSION` | 69 |
| `DATABASE_SCHEMA_VERSION` | 55 |
| `RESPONSE_BYTES` | 65,536 |
| `REQUEST_BYTES` | 16,384 |
| Occurrence lookup limit | 100,000,000 steps (phase 1 exceeded it until gaps were indexed) |

## Part A: what the driver emits

### A1. Where the data comes from in rust-analyzer

The driver adds one pass, `extend.rs`, after `emit` for each document it emits.

- `emit.rs` stays the CLI's code, so the SCIP bytes, and the harness's byte equality, do not
  change.
- The pass uses only public `hir`/`ide_db` 0.0.346 APIs. The builder confirms each name
  against the pinned sources.
- The vendored patch stays the single `compute_only` hunk.

**Trigger inventory.** Every source-level macro invocation, attribute-macro item and derive in
the document.
- *Found by:* walking the document's `ast::MacroCall`s, the items where
  `Semantics::is_attr_macro_call` holds, and the ADTs where `is_derive_annotated` holds.
- *Recorded:* **every** trigger, including one with nothing to report. For each: its kind
  (`FnLike`, `Attr` or `Derive`); the original range of the invocation, attribute or derive
  path; the macro's symbol; and, for an attribute or derive, the **annotated item's name
  range**, which is the item's own SCIP definition occurrence.

**Expanded tokens.**
- *Found by:* `expand_macro_call`, `expand_attr_macro` and `expand_derive_macro`.
- *Nested calls* are followed up to the existing `MAX_EXPANSION_DEPTH` (16).
- *Ownership:* a token belongs to the outermost source-level trigger of its `MacroCallLoc`
  chain.

**Origin of an expanded token:**
- `source`: the token maps exactly to a source token inside the trigger in this document,
  through `descend_into_macros_exact` or exact upmapping. That token is already a SCIP
  occurrence.
- `definitionBody`: its span is anchored in a `macro_rules!` or `macro` definition.
- `generated`: anything else, such as proc-macro `call_site` or `mixed_site` spans and
  built-in derive output.

**Call-ness**, decided on the expanded token: a `NameRef` that is the final segment of a
`CallExpr`'s callee path, or a `MethodCallExpr`'s name. This is the syntactic rule native Rust
measurement uses for `call_expression`, so constructors count, as they do natively. A macro
invocation is never a call.

**Target.**
- *Found by:* `IdentClass::classify_token(...).definitions()`, as in `StaticIndex`.
- *A non-local target* uses `emit.rs`'s moniker formatter.
- *A local target* uses the symbol of the SCIP definition occurrence at the local's
  definition range in this document. When there is no such occurrence, the token is counted
  as `unresolvedLocal` on its trigger.

**Generated member.** An item or associated item defined in an expansion whose name has no
exact source projection.
- *Recorded:* its moniker symbol, kind, display name, trigger and parent symbol.
- *Excluded:* a member whose name maps to source is already a SCIP definition, so it is not
  recorded as generated.

**Trigger accounting.** Each trigger records:
- its expansion status: `complete`, `expandError`, `depthLimit` or `capped`;
- `descended`: how many of this document's SCIP occurrences inside the trigger descend into
  its expansion;
- the counts of its `uses`, `generated`, `members` and `unresolvedLocal` records.

C5 needs these counts to give positive coverage credit.

A source token can descend into several expanded tokens. Its annotation is a call when any
exact descent with the same definition is in call position. The pass annotates only
occurrences that descend into an expansion. Native measurement already decides call-ness
outside macros, and this keeps the sidecar proportional to macro regions rather than to the
935,636 occurrences in this checkout's capture.

### A2. Protocol 2 and the sidecar file

`PROTOCOL` becomes 2. The protocol changes are:
- **Request:** names a second output, `"expansions": "out/<id>.rax.json"`, validated like
  `output`.
- **`ready`:** adds `"expansions": 1`, the sidecar format version.
- **`done`** (full and delta): adds `"expansions": {"bytes": N, "sha256": "<hex>"}`.

Trellis adds these fields to `RawReply` and `Reply` explicitly. Activation is covered in D5.

The sidecar is one canonical JSON document, closed on the Trellis side:

```json
{"v":1,"documents":[{
  "path":"src/x.rs","sha256":"<document text hash, as echoed>",
  "status":"complete",
  "triggers":[{"kind":"derive","range":[l,c,l,c],"macro":"<scip symbol|null>",
               "annotated":[l,c,l,c],"expansion":"complete",
               "descended":3,"uses":3,"generated":2,"members":1,"unresolvedLocal":0}],
  "uses":[{"occurrence":17,"range":[l,c,l,c],"call":true,"origin":"source","trigger":0}],
  "generated":[{"symbol":"<scip symbol>","call":false,"origin":"generated","trigger":0}],
  "members":[{"symbol":"<scip symbol>","kind":"Method","displayName":"fmt","parent":"<scip symbol>","trigger":0}]
}]}
```

- **`uses`** annotate an existing SCIP occurrence. `occurrence` is its index in that SCIP
  document, and its `range` is echoed back.
- **`generated`** records have no source projection. There is one per
  `(trigger, symbol, origin)`. `call` is true when any token merged into the record is a
  call.
- **Ranges** use SCIP's encoding.
- **Per-document `status`** is either `complete` or `capped:<bound>`. A capped document
  carries no records and no inventory.

### A3. Bounds, determinism and deltas

The driver bounds below are constants. Hitting one records a reason; it never fails the
emission.

| Bound | Value | Over it |
|---|---|---|
| Expansion depth | 16 (existing) | That trigger's `expansion` is `depthLimit` |
| Triggers per document | 10,000 | The document is `capped:triggers` |
| Expanded tokens walked per document | 1,000,000 | The document is `capped:tokens` |
| `generated` records per document | 50,000 | The document is `capped:generated` |
| `members` per document | 10,000 | The document is `capped:members` |

**Determinism.** Triggers sort by range, `uses` by occurrence index, and `generated` and
`members` by `(trigger, symbol, origin)`. The same analysis gives the same bytes.

**Deltas.** A delta's sidecar holds exactly the documents in `emitted`. The #1419 dependents
rule escalates when expansions could change outside the edited bodies:
- `macro_rules!` bodies are not eligible bodies;
- a changed body whose macro calls expand to an item escalates;
- proc-macro inputs answer `reload`.

The harness (A4) **tests** this closure rather than assuming it.

### A4. Release, pin and qualification

The driver's source hash changes, so #1419's flow runs again:
1. A new `ra-driver-<12 hex>` tag and release for the three targets.
2. `harness.py` at **harness version 4** on macOS.
3. The Linux qualify shards.
4. A pin PR. Its activation is covered in D5.

The CLI byte oracle stays the primary oracle. It still runs over the real producer handoff:
full emission, each document emitted alone, edit steps, nested roots and delta inputs. The
sidecar checks are additional oracles:

- **Full emission:** the full sidecar is byte-identical at the start and at the end.
- **Alone:** a document emitted alone has the same sidecar entry as in the full run.
- **Edit steps:**
  - Each **re-emitted** document's entry equals its entry in a *fresh full emission of the
    edited tree*.
  - Each **inherited** document's entry equals its base entry, and also its entry in that
    fresh full emission. Comparing an inherited entry only with the base would prove
    nothing.
- **A sidecar-only change:** the step plan includes edits that leave a document's SCIP bytes
  identical while its sidecar entry changes. One example is a `macro_rules!` body edit that
  turns a call into a non-call. The driver must re-emit or escalate.

A failure keeps the target unpinned. That target then keeps `rust-analyzer scip`.

## Part B: transport, validation and storage in Trellis

### B1. Transport

`drive()` bounds `out/<id>.rax.json` by `limits.extension_bytes` (128 MiB). It checks the
echoed byte count and SHA-256, and moves the file beside `index.scip`.

The descriptor gains an optional, closed field. It is absent when there is no sidecar:

```json
"extensions": [{"artifactOrdinal": 0, "kind": "rustAnalyzerExpansions", "version": 1,
                "relativePath": "...", "byteLength": N, "sha256": "..."}]
```

- `artifacts` stays SCIP-only, with at most one extension per artifact.
- Every existing descriptor stays valid, and means "no extensions". So the descriptor's
  `FORMAT_VERSION` can stay 1. This avoids a #632 re-import wave: retained inputs, pending
  queue rows and owner-supplied descriptors all keep importing as phase 1.

If the supervisor prefers a format 2, #632 governs instead:
- A retained format-1 descriptor fails check 1 and counts as a missing input. Its slot is
  cleared, and its `needsReimport` row stays until a validated publication.
- A queued request on a format-1 descriptor ends terminal with the typed reason
  `producer_output_invalid: descriptor format`. A terminal row never moves back, and the
  durable queue row is not reclassified as disposable.
- An owner-supplied format-1 descriptor is refused with the same typed reason.

For nested roots (#1636), each part's sidecar is concatenated into the snapshot sidecar, as
its SCIP documents are. A CLI run, an owner pickup and other producers carry no extension;
they admit exactly as in phase 1.

### B2. Validation, fallback routing and authentication

One bounded validator, `expansions::validate(paired_scip, sidecar, echoed, budget)`, checks
the exact paired bytes. It runs at two points.

**1. Before the resident attempt is accepted.** In `drive()`, it runs after
`check_documents` and before `Driven::Produced`. In `run_nested.rs`, it runs for each part
after that part's `check_documents`, so the whole nested resident attempt is accepted or
rejected together.
- A failure returns the typed resident error `extension_invalid`.
- `use_resident` maps that to `Used::Fallback("resident: extensions invalid (...)")`, and the
  run runs its batch command, the CLI, **once**.
- The handoff directory is cleaned first, as for any fallback. No pending request ever names
  the rejected inputs.
- Stale, cancelled, storage, `stateMismatch` and unknown-request results keep their existing
  paths.

**2. In staged admission (`artifact_pass`), before publication.** This is the authoritative
check, on the authenticated copied bytes.
- A failure here is an ordinary typed import failure, `producer_output_invalid`.
- Publication is atomic, so the prior generation stays selected.
- There is no fallback at this point, because the import is already enqueued.

The validator checks:
- **Format and size.** The JSON is closed and within the A3 bounds and `extension_bytes`.
- **Document coverage.** Every emitted SCIP document has exactly one entry. No entry names a
  document outside the artifact, and no path repeats. Each `sha256` equals the echoed or
  captured hash.
- **Annotations.** Every `uses[i].occurrence` indexes that document's occurrences and points
  at a non-definition, and its echoed range equals the occurrence's.
- **No duplicates.** No `(document, occurrence)` key, trigger, or
  `(trigger, symbol, origin)` generated key appears twice.
- **Ranges.** Every range is nonempty, on scalar boundaries, and valid in that document
  version, per #652 and the position rules. A `source` use lies inside its trigger.
- **Consistency.** Every index resolves, and every value comes from its closed set. Each
  trigger's counts equal its records. A capped document has no records.
- **Budget.** Aggregate bytes, rows and live memory are charged to the run's existing
  `BatchLimits` accounting. That accounting covers every artifact, every nested part, and,
  for a delta, the base entries re-decoded for inherited documents.

**Authentication.**
- **Capture row.** It records the sidecar's SHA-256 next to the SCIP artifact hash, which
  stays as it is.
- **Extension records.** Each record is a raw claim with its own `factDigest`. Its
  `capturedProofId` adds the sidecar hash and the paired artifact ordinal to the existing
  `trellis.capture-proof.v1` inputs, so the claim is bound to both files.
- **Occurrence claims** are unchanged.
- **Record kinds.** The `semantic_raw_proofs.record_kind` CHECK gains `useExtension`,
  `generatedUse` and `generatedMember`.

### B3. Storage and deltas

Each capture keeps its sidecar bytes next to `binary_bytes`. The derived index is rebuilt,
not migrated. The schema takes the **next batch value** at merge. Durable state is unchanged.

**Deltas** follow #1656's per-document rule:
- A re-emitted document takes the delta's entry.
- An inherited document takes the base capture's stored entry, re-decoded under the base
  identity.
- A base without a sidecar cannot serve a sidecar-bearing delta. The run escalates to full
  with the reason `base has no expansions`.
- Delta rule 2's runtime comparison already separates CLI runs and old driver hashes.

**Copy and witness reuse** must also prove three things unchanged, or else re-settle:
- the extension inventory;
- the trigger accounting;
- the generated-member symbols, as an affected-symbol set.

A dependent document whose producer use targets a generated member is affected when that
member's symbol changes or disappears.

## Part C: admission

### C1. Producer calls

A **producer call** is a phase-1 producer reference with call proof. It is admitted only
when all three hold:
1. The occurrence is admitted as a producer reference under the unchanged phase-1 rule. It
   lies in one recorded same-version `reference` gap, it has one canonical indexed internal
   target, and no exact native join applies.
2. A validated `useExtension` annotates it with `call: true`.
3. Its span is also contained in one recorded same-version **`callee`** gap.

If (3) fails, it stays a reference. A `call: true` annotation on an occurrence that joined
natively changes nothing, and exact native joins still run first.

A producer call is not a native `Call`. It has no `occ:v2` ID, ordinal, invocation range,
`regionIds` or `CallBinding`. Contract-v1's `Call`, `CallBinding` and dispatch rules are
unchanged. It is stored as the phase-1 fact plus `use: call | reference` and the C2 fields.

Real fixtures pin the cases:
- both gap families;
- only the `reference` family, where the use stays a reference;
- only the `callee` family, where nothing is admitted, as in phase 1;
- a native exact-join control.

### C2. Anchor, range and expansion fields

These follow ruling 1 and the owner's answer (4).

**Primary range:**
- **`source` rows** use the occurrence's own span, a real source range inside the gap.
- **`definitionBody` and `generated` rows** use the range of the **anchor**: the recorded
  same-version `reference` gap that contains the trigger.

**Expansion fields.** Every row that an extension covers gets:

```
expansion: {origin: "source" | "definitionBody" | "generated",
            trigger: {kind: "macroInvocation" | "attribute" | "derive", range}}
```

- **`trigger.range`** is kept separately. For a derive inside a larger attribute, it is
  narrower than the anchor.
- **"Macro argument"** origins are `source`.
- **The field name** is `expansion` because `origin` already projects the capture's
  generation origin.
- **Reserved values.** `annotation` and `decorator` are reserved for other producers.

The definition-site display is deferred. Whenever it comes, it never selects an owner and
never counts as a second site.

### C3. Generated uses, ownership and proof

**Anchor.** A `generatedUse` is admitted when:
- its trigger range lies in exactly one recorded same-version `reference` gap (the anchor);
- it lies inside no other trigger;
- its target resolves under C4's target rule.

A `call: true` generated use is a producer call when the trigger range also lies inside one
recorded `callee` gap.

**Owner, and parent for a member.**
- **Fn-like trigger:** phase 1's rule, applied to the trigger range: the unique innermost
  measured declaration that contains it.
- **Attribute or derive trigger:** the trigger and the annotated item are siblings, so
  containment cannot find the item. Instead, the item is proved separately: its `annotated`
  name range must exactly join **one** native declaration of the same version, as a
  `declarationName` join.
- **No exact join:** the owner is absent. A generated member with no proved parent is the
  typed skip `UnprovedGeneratedParent`. The containing module is never promoted to owner.

**Proof variants.**
- **A `source` row** keeps `derivedFrom`, which names the occurrence, and adds
  `extensionDerivedFrom`, which names the `useExtension` claim. The two form one proof unit.
- **A generated row** has `derivedFrom: {recordKind: "generatedUse", factDigest,
  provenanceId}`. There is no occurrence to name.
- **A row whose target is a generated member** adds `targetDerivedFrom`, which names the
  member's `generatedMember` claim.

**One winning proof per row.** A row is keyed by `(document, version, primary range,
target)`. Its call flag, origin and trigger all come from **one** proof; no row mixes one
proof's origin with another's call flag. The winner is chosen in this order:
1. Call proofs before reference proofs.
2. Then origin: `source`, then `definitionBody`, then `generated`.
3. Then phase 1's order: producer selection, then the smallest fact digest, then the
   captured proof ID.

**Typed skips.** These are the same as phase 1's:
- `CrossesReferenceGap` for a trigger that crosses gaps.
- `MissingReferenceTarget` or `AmbiguousReferenceTarget` for a missing or ambiguous target.
- An unlocated skip for the trigger's region when `unresolvedLocal` is nonzero.

### C4. Generated members

**Identity.** A member's ID is
`generatedMemberId = H("trellis.generated-member.v1", {document, contentHash, ownerSyntaxId,
symbol})`. Its SCIP moniker symbol makes it distinct; its display name and kind are not
identity. It is stored with:
- the anchor and the trigger;
- its kind and display name;
- its proved parent (C3);
- its proof.

When two members in one document version share a symbol, neither becomes a fact, and uses of
that symbol are `AmbiguousReferenceTarget`.

**Uses in phase 2** (owner ruling 1):
- **(a) As a target.** A producer use whose symbol is a member's symbol resolves to that
  member. The row reports `targetSyntaxId` as the parent, and
  `targetMember: {id, displayName, kind}`. Deduplication and order use `generatedMemberId`.
- **(b) In Explore.** The declaration view lists the parent's members in a
  `generatedMembers` group.
- **(c) Nowhere else.** Native call bindings, Find, `search_symbols` and the rules engine do
  not see generated members. [Phase 3](#phase-3-plan-the-full-producer-evidence) changes
  this.

### C5. Call coverage needs a positive proof

A `callee` gap G earns call credit only when the extension positively accounts for G. All of
these must hold:
1. **The document is fully inventoried.** Its extension is `complete`: not capped, and with
   its trigger inventory present.
2. **One trigger covers G exactly.** Exactly one trigger T has a range equal to G's range:
   an invocation trigger for a whole-invocation gap, or an attribute trigger for an
   attribute gap.
   - A gap with no trigger earns no credit; a `macro_rules!` body gap is one example.
   - Neither does a gap that triggers only intersect.
3. **The expansion finished.** T's `expansion` is `complete`, and so is every trigger nested
   in it.
4. **Every descended occurrence is annotated.** T's `uses` count equals T's `descended`.
   Trellis cannot tell from SCIP which occurrences descended, so this count is what makes
   the proof positive.
5. **Nothing is left unresolved.** T's `unresolvedLocal` is 0, and every `generated` record
   of T was admitted or deduplicated without a skip.
6. **Nothing blocks the region.** No located skip intersects G, and no unlocated skip blocks
   the document.
7. **The references are covered too.** Phase 1's reference credit holds for the same region.

**What credit does.**
- **Zero calls can earn it.** A positively proved region with zero calls earns credit.
- **Native completeness.** A credited G leaves #1674's call `completeness.gapDocuments` only
  for explicitly scoped reads of the subjects it covers.
- **Native evidence stays separate.** Native traversal, counts and labels stay distinct.
- **Missing data never earns it.** No extension, a capped document or a missing count all
  mean no credit.

**Before slice 6.** Until slice 6 lands, a generated use whose target would be a generated
member is an unresolved target. It blocks its region conservatively.

### C6. Status tallies

- Recovered calls and generated uses leave the opaque counters, as phase 1's references do.
- Skips keep their typed buckets.
- `describe`, the scope rows and the CLI and HTTP status gain `producerCalls`.

## Part D: reporting and paging

### D1. One ordered stream per standalone relation

Each relation is one stream with three segments, in this order:
1. Native calls, in #1700's order.
2. Producer calls.
3. Producer references.

Segments 2 and 3 use an order that an index can serve:
- **Callers:** path, language, start and end, then the target's language, path and ID.
- **Callees:** the owner first, then the same keys.

This replaces phase 1's caller order, which started with role and proximity. That order is a
stability rule, not a correctness rule. Keeping it would mean materializing and sorting the
whole relation for every page (CLAUDE.md, "Building and testing proportionately"). Explore
uses the same order. After deduplication the row key is unique, so the stream is totally
ordered.

### D2. Standalone call lists

These rules cover `trellis_incoming_calls` and `trellis_outgoing_calls`, applying #1700
directly.

**Inputs.**
- `offset` and `limit` count **kept stream rows** across all segments (owner answer 8).
  `limit` is at most 50.
- A new input, `segment?: "all" | "producer"`, defaults to `"all"`. With `"producer"`, the
  stream is segments 2 and 3 only. The D4 handoff uses it.

**Rows.**
- **Native rows** stay in `callers` / `calls`, unchanged.
- **Producer calls** join the same collection as a second item variant,
  `ProducerCallItem` / `CompactProducerCall`. Each has:
  - `evidenceTier: "producer"` and `use: "call"`;
  - `expansion` and `targetMember` when known;
  - its proof ID;
  - no `callId`, `ordinal`, `binding` or `bindingMatch`.
- **Producer references** stay in `data.references.items`.

**Ends, at the end of the whole stream.**
- An `offset` equal to the stream's length gives an empty last page.
- An `offset` past the end fails `range_too_large`.
- `nextOffset` is null exactly on the last page.
- `truncated` is true exactly when `nextOffset` is not null.

**Fitting a page.**
- A page holds rows `offset .. offset+limit`, fitted to `RESPONSE_BYTES` in stream order.
- The fit charges everything the page carries:
  - `page` and `nextCall`;
  - the segment counters, at worst-case digits;
  - `referenceCoverage`;
  - the proof closure of every emitted row.
- If the first row cannot fit even alone, the call fails `range_too_large`. It never returns
  a success that makes no progress.
- `nextCall` is included when its frame fits `REQUEST_BYTES`.

**Totals and native labels.**
- `data.producerCalls.total` and `data.references.total` count their whole segments on every
  page.
- `omitted` counts the segment's rows that are not on this page.
- The native segment still has no total.
- `boundSites`, `unprovenSites` and #1700's pinned last-page recount keep their native
  meaning.

**A bounded read path.**
- **Indexed reads.** Each producer page is one indexed pass with O(`limit`) memory. Callers
  read through `(target, path, language, start, end, …)` and callees through
  `(owner, path, …)`.
- **Totals.** These are counted over the same indexes, with the scope filters applied.
- **Work bound.** The existing work bound (`references::site_limit`, 250,000) gives a typed
  `bounded_work` failure, never a timeout.
- **Pages past the native segment.** A page whose `offset` reaches past the native segment
  reads the native relation to its end. That costs no more than #1700's last page.
  `segment: "producer"` skips the native read.

**Stability across a revision.**
- At a pinned basis, pages neither repeat nor skip rows.
- When the basis moves, the call fails `revision_conflict`, and the client restarts at
  offset 0.
- Unpinned pages at an `offset` past 0 are labelled as in #1700.
- No opaque token is minted.

### D3. Explore

Callers and callees sections insert the producer-call segment, as typed `producerCalls`
rows, between the native rows and the reference rows.
- `total` counts all three segments.
- `nextOffset`, the terminal and past-total rules, and the round-robin fit are unchanged.
- `meta.referenceProvenance` also closes over producer calls.

### D4. Call graph: a pinned per-subject handoff

This follows owner answer 3. Under #1701, a graph built at one basis is not frozen: the soft
deadline or the native byte fit can change which subjects are expanded and retained. So
**the graph has no offset of its own**.

**What a graph answer carries.** As in phase 1, it fits a bounded sample of producer calls
and references for its retained subjects. It then adds
`data.producerHandoff: {tool, arguments, subjects}`:
- **`tool`** is the standalone tool for the graph's direction.
- **`arguments`** are shared by every subject: `segment: "producer"`, the answer's
  `expectedBasis`, and the scope arguments.
- **`subjects`** has one `{symbolId, offset, total}` entry for each retained subject that
  still has unemitted producer rows. `offset` counts the rows this answer emitted for that
  subject.

The client adds `symbolId` and `offset` to the shared arguments.

**When the scopes differ.** The handoff assumes the standalone filters select exactly the
relation the graph read; a test pins this. If they differ, `offset` is 0. Rows may then
repeat, but never skip.

**Fitting.** Handoff entries are fitted after the sample, in subject order. Entries that
don't fit are counted in `producerHandoff.omitted`.

**Stability.** Each continuation is a standalone read of one named subject at a pinned
basis. It does not depend on what any graph attempt expanded, retained or cut.

**Unchanged:** the native result, `callSiteCount`, the frontiers, and the core and browser
graphs.

**Test.** A deadline hook makes two attempts at one basis stop at different points. Each
attempt's handoff pages must neither skip nor repeat rows for its subjects.

### D5. Catalog, versions and activation

**Inputs.** The list tools add `segment`. The graph's inputs are unchanged.

**Outputs.**
- **Incoming and outgoing items** become `anyOf` native item | `ProducerCallItem`, in full
  and compact form. Both tools add `data.producerCalls`.
- **`ReferenceItem`** adds `use`, and optional `expansion` and `targetMember`.
- **`ReferenceProof`** adds the C3 variants.
- **The graph** adds `producerHandoff`.
- **Explore** takes the same DTOs.

The ordinary frame limits stay. Every landing that affects a schema runs two checks: the
Explore entry cap (12,288 bytes) and the full-catalog headroom.

**Versions.**
- **`toolVersion`:** the **next batch value** the supervisor assigns at merge. The catalog
  fixtures are re-blessed.
- **Database schema:** its next batch value.
- **Resident rust-analyzer protocol:** 2.
- **Sidecar format:** 1.
- **Descriptor:** an optional `extensions` field in format 1, or format 2 under #632 (B1).
- **Unchanged:** the MCP envelope, `RESPONSE_BYTES`, `REQUEST_BYTES` and `CATALOG_BYTES`.

**Activation.** A protocol-2 driver pin never goes live on main before the protocol-2
reader.

- **Slice 2** builds, releases and qualifies the driver, but does **not** land the pin.
- **One PR** lands slice 3's reader together with three things:
  - the pin change: the new `driverSourceSha256` and each target's `driverSha256`;
  - the checked-in driver sources, so the source-hash unit test stays green.
- **Until that PR,** main runs the v1 driver on its v1 pin.
- **A Trellis release** ships the driver its pin names for each target.
  - A target whose v2 driver has not qualified has no `driverSha256`.
  - It falls back to `rust-analyzer scip`, which gives phase-1 evidence.
  - It never runs a v1 driver against a v2 reader.

## Phase 3 plan: the full producer evidence

**Direction.** This is the owner's principle (2026-12-17): "We should be expanding to
producer evidence; it's better than native evidence." Phase 3 includes the full producer
evidence that phase 2 deliberately holds back:

1. **Producer calls traverse the call graph as tagged edges.** The edge is
   `{from, to, evidence: "producer", proofId, expansion}`.
   - It has no native `call` object and is never grouped with native edges or counted in
     `callSiteCount`.
   - A node first reached through such an edge carries `reachedBy: "producer"`.
   - Producer edges get their own fan-out budget, sized from slice 7's measurement. It is
     counted apart from `maxCalls`, so native expansion never loses room.
   - When that budget runs out, the frontier reason is `producerBudget`.
   - #1701's deadline rule and prefix guarantee cover producer edges unchanged.
2. **Generated members become findable** through `search_symbols`, `declaration`, Explore
   lookup and Find.
3. **Native calls bind to generated members where the producer proves it.** An example is
   `point.fmt(..)` or `x.clone()` resolving to a derived member. The native `Call` keeps its
   identity; only its binding gains the member as a proved target.

**Design questions to settle then:**
- **Synthetic declaration identity and display.**
  - Whether a generated member gets a declaration ID: derived from `generatedMemberId`, or
    from a new synthetic `SyntaxId` family.
  - How it displays: its path, range (the anchor) and kind label, and its relation to its
    parent.
  - How it behaves under rules, metrics and the browser.
  - How a `CallBinding` names a target that is not a native declaration without breaking
    contract-v1's target invariants.
- **Completeness per hop.**
  - An edge reached through a producer is proved only by an admitted call, or in a region
    with positive C5 credit.
  - A subject whose `callee` gaps lack credit marks its outgoing hop `partial`.
  - A path that crosses any producer edge is reported as depending on the producer.
  - How these combine with #1674's per-subject completeness and #1701's named unproven
    groups.
- **Browser and core graph.** Whether the browser graph and core `GraphResult` gain producer
  edges, or only the MCP graph does.

## Tests

### Driver

These run in the driver's CI, on fixture crates.

- **Origins and triggers.**
  - Each origin.
  - Each trigger kind and its annotated range, including a derive whose item is a sibling.
  - Nested macros.
- **Call flag.**
  - Path, method and constructor calls.
  - A use that is not a call.
  - An argument used both as a call and as a value.
- **Generated members.**
- **Trigger accounting:** `descended` and the record counts.
- **Expansion status:** `expandError` and `depthLimit`.
- **Caps:** every cap gives a record-free capped document.
- **Determinism.**
- **Harness v4.**
  - Full, alone and step oracles.
  - Inherited entries compared with a fresh full emission.
  - A case where the SCIP is unchanged but the sidecar changed.
  - The CLI byte oracle over nested and delta inputs.

### Trellis transport and admission

These run in the semantic import and batch store tests.

**Validation and fallback.**
- Each failure of the pre-acceptance validator gives exactly one CLI run, which publishes
  phase-1 evidence.
- A late invalid nested sibling gives no mixed publication, and leaves no pending request
  that names replaced inputs.
- A failure in staged admission is a typed import failure; the prior generation stays
  selected.
- Missing or duplicate document entries, and duplicate annotation keys, are rejected.
- The aggregate budget is charged across nested parts and the delta base.
- The authentication fields are part of capture and proof identity.

**Admission.**
- **C1, on real fixtures.** Both gap families, each family alone, and the exact-join
  control. Native `Call` and `CallBinding` rows are byte-identical with and without the
  sidecar.
- **Each origin.**
  - Its primary range: the anchor range for generated rows.
  - The trigger range.
  - The owner, including a derive's sibling item.
  - The skip for an unproved owner.
  - The module is never promoted.
- **Proofs.** The proof variants, and the choice of winning proof. Proofs that disagree are
  never mixed.
- **Member identity, and member collisions.**
- **Typed skips,** including `unresolvedLocal`.
- **Deltas.** Delta inheritance, and the escalation when the base has no sidecar.
- **Reuse checks.** Member-symbol changes in affected-symbol checks and witness reuse.
- **Each C5 clause,** including:
  - a gap with no trigger;
  - a trigger that only intersects the gap;
  - a proved region with zero calls.
- **Slice 5** blocks on would-be member targets.
- **Other batches.** CLI, pickup and other-producer batches are unchanged.
- **Descriptors.** A descriptor with no extension stays valid; or, under format 2, it gets
  the typed #632 outcomes.

### MCP and Explore

These run in `--test mcp`.
- **Pinned paging.** Pages neither repeat nor skip, across all three segments, at a pinned
  basis.
- **Segment boundaries.** A page that spans segments, and `segment: "producer"`.
- **Stream ends.** An offset at the end, and one past it, measured against the whole stream.
- **Fit charges.** Metadata and proof closure are charged; a zero-progress fit fails.
- **Continuation size.** `nextCall` at the request cap.
- **Basis.** `revision_conflict`, and the labels of an unpinned page.
- **Bounded reads.** The work-bound failure, and O(`limit`) memory on a large relation.
- **Graph handoff.** Scope equivalence, and the deadline-hook case.
- **Explore** with the producer-call segment.
- **Schemas.** Closed-schema negatives, and the catalog and Explore checks.

### Lanes

- lint;
- the whole `--lib`;
- `--test mcp`;
- `tools/resident-ra/test_*.py`;
- the semantic import tests.

## Measurements

The supervisor runs these on the host. The implementation supplies the inputs. No counts are
asserted here.

- **Acceptance: macro-region callers, before and after.** Run the same Trellis commit with
  the baseline (phase 1) binary and the candidate binary. Give each a fresh index and the
  same pinned driver inputs. Count:
  - producer calls and the distinct callers they add;
  - references that are now calls;
  - generated uses and members;
  - documents that leave the call `gapDocuments` count, under the same query corpus.
- **Driver cost.**
  - Full emission time and peak RSS, with and without the new pass.
  - Sidecar bytes.
  - Delta time per step.
- **Admission cost.** Lookup steps, against the 100,000,000-step limit.
- **Paging.** Bytes per page, pages to drain the largest relation in the corpus, and per-page
  read time on it.
- **Traversal feasibility.** This is slice 7, data collection only. See the
  [slice plan](#slice-plan).

## Amendments the slices will propose

Each amendment is its own file, with a pointer at the rule it changes.

**`local-topology/1690-resident-ra-expansions.md`** amends the
[#1419 resident driver amendment](../amendments/local-topology/1419-rust-analyzer-resident.md).
It covers:
- protocol 2;
- the sidecar and its bounds;
- the pre-acceptance validator and the CLI fallback;
- activation.

**`0017-conformance-corpus-storage-and-producers/1690-harness-expansions.md`** amends the
[#1419 delta-mode pin](../amendments/0017-conformance-corpus-storage-and-producers/1419-rust-delta-mode-pin.md).
It covers the harness v4 oracles.

**`contract-v1/1690-producer-calls-and-expansions.md`** amends the
[#1684 contract-v1 amendment](../amendments/contract-v1/1684-producer-references-in-native-gaps.md).
It covers:
- producer calls;
- the anchor and trigger;
- owners;
- proof variants and winners;
- generated members;
- positive call coverage;
- the descriptor's `extensions`;
- the fact that `Call` and `CallBinding` are unchanged.

**`0019-rust-expression-macro-measurement/1690-expansion-evidence.md`** amends the
[#1684 Decision 0019 amendment](../amendments/0019-rust-expression-macro-measurement/1684-producer-references-in-native-gaps.md).
That amendment's "no call, expansion origin, trigger or generated member" becomes C1–C5.

**`mcp-readonly-pilot-contract/1690-producer-calls-and-paging.md`** amends:
- the [#1684 MCP amendment](../amendments/mcp-readonly-pilot-contract/1684-producer-references-in-native-gaps.md),
  including its "Known phase 1 limit";
- [#1700](../amendments/mcp-readonly-pilot-contract/1700-call-list-paging.md);
- #1674's summary;
- #1584's rows.

It covers the stream, its order and read path, the rows, the graph handoff, coverage, the
catalog and `toolVersion`.

## Slice plan

1. **Reference paging, in Trellis only.** D1–D5 for the native segment and the phase-1
   reference segment:
   - the producer order and its indexes;
   - `segment`;
   - the graph handoff;
   - the catalog and `toolVersion`.

   It does not wait for the driver.
2. **Driver pass and protocol 2,** in parallel with slice 1:
   - `extend.rs`, the sidecar, its bounds, harness v4 and the fixtures;
   - the release tag;
   - macOS and Linux qualification, which takes several hours.

   **No pin lands in this slice** (D5).
3. **Reader, storage and pin, in one PR:**
   - protocol 2 on the Trellis side;
   - the shared validator and fallback routing;
   - the descriptor's `extensions`;
   - authentication, storage and delta inheritance;
   - the schema bump;
   - the v2 pin.

   It publishes no new facts yet.
4. **Producer calls:** C1, C2, C6, and the producer-call segment in D2–D4.
5. **Generated uses and call coverage:** C3 and C5. Would-be member targets block coverage
   conservatively until slice 6.
6. **Generated members:** C4.
7. **Traversal measurement** (owner ruling 2). This is data collection only, with no product
   traversal.
   - **Harness.** A test-support or tool-only harness (`tools/`, or a `test-support` feature
     path) builds the MCP call graph twice for each query. One build uses native edges only.
     The other also follows admitted producer calls as tagged edges, under the existing
     `maxNodes`, `maxCalls` and #1701 deadline.
   - **Inputs.** It runs on the Trellis repository at a fixed source revision, with a fixed
     query set:
     - the #1701 benchmark's graph queries;
     - the subjects with the most producer calls after slice 4;
     - callers and callees at depths 1 to 3.
   - **Report, with and without producer edges:**
     - node and edge counts, and their growth;
     - the deadline-hit rate under #1701's soft budget (landed in #1709);
     - the `partial` rate;
     - latency at p50, p95 and max.
   - **Uses.** The supervisor runs it on the host and records the inputs with the counts.
     The result sizes Phase 3's producer fan-out budget.

   It can run once slice 4 lands. It does not wait for slices 5 and 6, which only add
   generated uses.

The acceptance measurement runs after slice 6.

## Alternatives considered

- **Put the extension data in the SCIP file.** Rejected: it breaks the CLI byte oracle, and
  SCIP has no call role.
- **Annotate every occurrence.** Rejected: about a million records, for data native
  measurement already has.
- **Make producer calls native `Call` records.** Rejected: that invents IDs, ordinals and
  invocation ranges.
- **Validate the sidecar only in staged admission.** Rejected: by then it is too late for
  the CLI fallback (B2).
- **Give the graph an offset that replays it.** Rejected: the replay is not stable under
  #1701's soft cut or the native fit (D4).
- **Opaque cursors, or separate call and reference cursors.** Rejected: offset plus
  `expectedBasis` already gives stable pages, and Explore already uses one flat stream.
- **Keep the role/proximity order for producer rows.** Rejected: every page would have to
  sort the whole relation.

## Remaining questions

The owner's rulings of 2026-12-16 and 2026-12-17 answer the first draft's eight questions.
One choice remains for the supervisor:

- **Descriptor format.** Recommended: an optional `extensions` field in format 1, so
  existing retained, queued and owner-supplied descriptors stay valid (B1). The alternative
  is format 2, with #632's typed outcomes.

Phase 3's design questions (synthetic declaration identity and display, and completeness per
hop) are for the Phase 3 design. They are not open for phase 2.
