# Design: resident rust-analyzer call-ness and reference paging (#1690)

**Status: proposed design for epic 40 phase 2, for supervisor review and owner answers.**
No product code is in this change. It builds on #1684 phase 1
([design](1684-producer-evidence-in-native-gaps.md), merged in #1721) and lists the contract
amendments each slice will propose. It does not write them yet.

## The rulings this design implements

- **#1684 owner rulings (2026-12-13)**, recorded on
  [#1684](https://github.com/SquashMerge/trellis/issues/1684):
  - (0) Producer evidence is first-class. Nothing that validates and resolves is dropped.
  - (1) A macro- or annotation-generated tree binds to one anchor: the trigger's recorded
    native gap in the same document version. Real source ranges keep their range;
    generated ones carry the anchor range and an origin marker.
  - (2) Every record states what the producer proved: a call where its data identifies
    one, otherwise a reference.
  - (3) Source-less generated output is included with origin `generated`,
    `definitionBody` or `source`.
  - Naming addendum: no "gap" on public surfaces.
- **#1690 scope (owner, 2026-12-13).** Extend the in-tree resident driver
  (`drivers/rust-analyzer`, #1419) to emit call-ness, expansion origin, triggers and
  generated members. It is bounded and versioned and follows #1419's pin and release flow.
- **Reference paging (owner, 2026-12-14)**, in
  [this comment on #1690](https://github.com/SquashMerge/trellis/issues/1690). Phase 1
  returns references in `trellis_incoming_calls`, `trellis_outgoing_calls` and
  `trellis_call_graph` as a bounded sample with no continuation. Phase 2 adds a
  continuation to those tools. Explore already pages them.

## What exists today

**The driver.** `drivers/rust-analyzer` is its own Cargo workspace on `ra_ap_*` 0.0.346.
It speaks NDJSON protocol `v: 1` and writes one SCIP index to `out/<id>.scip` (`write_output`
in `src/main.rs`). The qualification harness (`tools/resident-ra/harness.py`) requires two
things:
- a full emission byte-identical to `rust-analyzer scip .`;
- every re-emitted document equal to the CLI's output, by bytes or admitted evidence.

`emit.rs` is the CLI's loop over `StaticIndex::compute_only`. For each source token,
`StaticIndex` uses `descend_into_macros_exact` to find definitions. So every SCIP occurrence
has a real source range, and the expanded syntax that decided its definition is thrown away.

**The Trellis side of the protocol.** It is `src/producer/resident_use.rs`:
- `RawReply` is `deny_unknown_fields`.
- `output_path` returns `out/{id}.scip`.
- `check_documents` checks the echoed document hashes.

`run.rs` `drive()` bounds the file to 256 MiB, moves it into `<run>/out` and hands it on.
`batch::write_batch` names it in `batch/descriptor.json` as the run's only `ArtifactEntry`.
The descriptor is `FORMAT_VERSION` 1, `deny_unknown_fields`, and every entry is decoded as
SCIP. No producer emits anything beyond SCIP today. #1545's relationships travel inside SCIP.

**Admission.** `semantic_import/join.rs` `join_occurrence` runs these steps:
1. It tries the exact native reference join.
2. Otherwise, for a non-definition, `store.reference_gap` asks whether the span is
   contained in one recorded `reference` gap.
3. If it is, `classify_producer_use` yields `ProducerUse::Reference` or a typed
   `ReferenceSkip`.
4. `join_call` binds a semantic `CallBinding` only to a native `Call` at an exact callee span.

The native `Call` record (contract-v1, measured anchor joins) has these fields: an
`occ:v2` ID, a required executable-container owner, an ordinal, the invocation range and an
optional callee range. A `CallBinding.callId` exists only for an exact compatible join.

**Reads.** `store/mcp_read.rs` `read_producer_references` reads every matching row. The
order is:
- callers: role, proximity, path, language, span, target;
- callees: SQL order.

`mcp/projection.rs` `with_references` fits the longest prefix after native rows, under the
reservation from `fits_with_reference_reservation`. #1700's `offset` pages native calls
only. Every page repeats the same reference sample (`readers.rs` reads it in full on every
page). Explore (`explore/project.rs`) pages one flat stream, native rows then reference
rows. The call graph has no continuation.

**Constants on main:**

| Constant | Value |
|---|---|
| `TOOL_VERSION` | 69 |
| `DATABASE_SCHEMA_VERSION` | 55 |
| `RESPONSE_BYTES` | 65,536 |
| `REQUEST_BYTES` | 16,384 |
| Production occurrence lookup limit | 100,000,000 steps, which phase 1's host measurement exceeded before it indexed gaps |

## Part A: what the driver emits

### A1. Where the data comes from in rust-analyzer

The driver adds one pass, `extend.rs`, after `emit` for each document it emits. `emit.rs`
stays the CLI's code, so the SCIP bytes, and the harness's byte equality, do not change.
The pass uses only public `hir`/`ide_db` 0.0.346 APIs. The builder confirms each name
against the pinned sources; the vendored patch stays the one `compute_only` hunk.

| Datum | How the pass gets it |
|---|---|
| **Trigger.** The source-level invocation, attribute or derive whose expansion produced the token. | Walk the document's `ast::MacroCall`s, items for which `Semantics::is_attr_macro_call` is true, and ADTs for which `is_derive_annotated` is true. For an expanded token, `hir_file_for(parent)` gives its macro file. Follow the `MacroCallLoc` chain to the outermost call whose `ast_id` is in this document. Its kind (`FnLike`, `Attr` or `Derive`) and the original call range of its invocation, attribute or derive path are the trigger. |
| **Expanded tokens.** | Use the sema expansion calls `expand_macro_call`, `expand_attr_macro` and `expand_derive_macro`. Recurse into nested calls in the expansion up to the existing `MAX_EXPANSION_DEPTH` (16). |
| **Origin of an expanded token.** | `source`: the token maps exactly (`descend_into_macros_exact` from a source token, or exact upmapping) to a source token inside the trigger in this document; that token is already a SCIP occurrence. `definitionBody`: its span is anchored in a `macro_rules!` or `macro` definition (the span anchor's AST node is the definition, not the call). `generated`: anything else, such as proc-macro `call_site` or `mixed_site` spans and built-in derive output. |
| **Call-ness**, on the expanded token. | The token is a `NameRef` and is one of: the final segment of the path that is a `CallExpr`'s callee expression (`f()`, `m::f()`, `T::f()`); a `MethodCallExpr`'s name (`x.f()`). This is the same syntactic rule native Rust measurement uses for `call_expression`, so tuple-struct and variant constructors count, as they do natively. A macro invocation is never a call. |
| **Target.** | `IdentClass::classify_token(...).definitions()`, as `StaticIndex` does. A non-local target uses the moniker formatter in `emit.rs`. A local uses the symbol of the SCIP definition occurrence at the local's definition range in this document. With no such occurrence the record is left out and counted as `unresolvedLocal`. |
| **Generated member.** An item or associated item defined in an expansion whose name token has no exact source projection. | Walk the expansion's items: `ast::Fn`, `Const`, `TypeAlias`, `Impl` items and so on. Record the moniker symbol, kind (`def_to_kind`), display name, trigger and parent symbol: the `impl` self type, or the annotated item. A name that maps to source is already a SCIP definition, so it is not a generated member. |
| **Expansion status**, per trigger. | `complete`, or one of `expandError` (the `ExpandResult` carries an error), `depthLimit` or `capped`. Only `complete` triggers can give coverage (C5). |

A source token can descend into several expanded tokens, for example a macro argument used
twice. Its annotation is a call when any exact descent with the same definition is in call
position. A call is also a reference.

The pass annotates only occurrences that descend into an expansion. Native measurement
already decides call-ness outside macros. This keeps the sidecar proportional to the macro
regions, not to the 935,636 occurrences of this checkout's capture.

### A2. Protocol v2 and the sidecar file

- **The request.** `PROTOCOL` becomes 2. A request names a second output, `"expansions":
  "out/<id>.rax.json"`, validated like `output` (same stem, fixed suffix).
- **The reply.** `ready` adds `"expansions": 1`, the sidecar format version. `done` (full
  and delta) adds `"expansions": {"bytes": N, "sha256": "<hex>"}` for the file it wrote.
  Trellis adds these fields to `RawReply` and `Reply` on purpose, since the parser rejects
  unknown fields.
- **One protocol.** A v1 driver cannot answer a v2 request. With no backward compatibility,
  Trellis speaks only v2 to the rust-analyzer driver. The Pyrefly, TypeScript and Java
  drivers keep v1. A driver that does not answer v2 is unqualified: the existing pin check
  already fails on its hash.

The sidecar is one canonical JSON document. Key order is fixed and the format is closed
(`deny_unknown_fields` on the Trellis side):

```json
{"v":1,"documents":[{
  "path":"src/x.rs","sha256":"<document text hash, as echoed>",
  "status":"complete",
  "triggers":[{"kind":"fnLike","range":[l,c,l,c],"macro":"<scip symbol|null>","expansion":"complete"}],
  "uses":[{"occurrence":17,"range":[l,c,l,c],"call":true,"origin":"source","trigger":0}],
  "generated":[{"symbol":"<scip symbol>","call":false,"origin":"generated","trigger":0}],
  "members":[{"symbol":"<scip symbol>","kind":"Method","displayName":"clone","parent":"<scip symbol>","trigger":1}],
  "counts":{"unresolvedLocal":0}
}]}
```

- **`uses`** annotate an existing SCIP occurrence. `occurrence` is its index in that SCIP
  document's `occurrences`, and the occurrence's `range` is echoed so that drift is caught.
- **`generated`** are uses with no source projection (`definitionBody` or `generated`). The
  driver merges duplicates within one trigger: one record per `(trigger, symbol, origin)`,
  with `call` true when any merged token is a call.
- Ranges use SCIP's encoding (UTF-8 code units from line start), so Trellis converts them
  with the same code as the SCIP occurrences they sit beside.
- **Per-document `status`** is `complete` or `capped:<bound>`. A capped document carries no
  `triggers`, `uses`, `generated` or `members`, never a partial list.

### A3. Bounds, determinism and deltas

**Driver bounds** (constants in `extend.rs`). The cap reason is recorded rather than
failing the emission:

| Bound | Value | Over it |
|---|---|---|
| Expansion depth | 16 (existing) | `depthLimit` on that trigger |
| Triggers per document | 10,000 | document `capped:triggers` |
| Expanded tokens walked per document | 1,000,000 | document `capped:tokens` |
| `generated` records per document | 50,000 | document `capped:generated` |
| `members` per document | 10,000 | document `capped:members` |
| `uses` per document | the SCIP document's occurrence count | (impossible; an internal error) |

**Determinism.** Records are sorted:
- `uses` by occurrence index;
- `triggers` by range;
- `generated` and `members` by `(trigger, symbol, origin)`.

The same analysis gives the same bytes.

**Deltas.** A delta's sidecar holds exactly the documents in `emitted`. The #1419 dependents
rule already escalates any step whose expansions could change outside the edited bodies:
- `macro_rules!` bodies are not eligible bodies, so editing one is a shape change;
- a changed body whose macro calls expand to an item escalates;
- proc-macro inputs `reload`.

So a document's sidecar, like its SCIP, depends only on what that rule bounds. The harness
(A4) checks this rather than assuming it.

### A4. Release, pin and qualification

The driver's source hash changes, so the #1419 flow runs again:
1. A new `ra-driver-<12 hex>` tag and release for the three targets.
2. `harness.py` at **harness version 4** on macOS.
3. The `rust-analyzer-driver-qualify.yml` shards for each Linux target.
4. A pin PR records `driverSourceSha256` and the per-target `driverSha256` in the hardware
   profile.

The unit test that compares `driverSourceSha256` with the checked-in sources already forces
the pin to ship with the driver change.

Harness v4 adds sidecar checks to every existing check:
- the full sidecar is byte-identical at the start and the end;
- each document emitted alone gives the same sidecar entry as in the full run;
- after each edit step, every re-emitted document's entry equals that document's entry in
  a fresh full emission of the edited tree, and every inherited document's entry equals its
  entry at the base.

The sidecar has no CLI counterpart, so it is compared with the driver's own full emission.
SCIP equality with the CLI is unchanged. A failure here keeps the target unpinned, and the
target keeps `rust-analyzer scip`.

## Part B: transport, validation and storage in Trellis

### B1. Transport

`drive()` bounds `out/<id>.rax.json` as it does the SCIP file. Its bound is
`limits.extension_bytes`, 128 MiB, half the artifact bound. It checks the echoed byte count
and SHA-256, and moves the file into `<run>/out` beside `index.scip`.

The batch descriptor goes to `FORMAT_VERSION` 2 and adds:

```json
"extensions": [{"artifactOrdinal": 0, "kind": "rustAnalyzerExpansions", "version": 1,
                "relativePath": "...", "byteLength": N, "sha256": "..."}]
```

`check_artifacts` keeps treating `artifacts` as SCIP. `extensions` is a separate,
closed list, at most one per artifact. The nested-root concatenation (#1636) concatenates
sidecars as it does SCIP documents. Paths are already disjoint, and a duplicate path is the
existing typed failure.

There is no sidecar for a CLI run, an owner pickup or another producer. Those batches admit
exactly as in phase 1.

### B2. Authentication and validation

`artifact_pass` copies the sidecar with the same length and hash checks. It then decodes it
after its SCIP artifact, under the same `AuthenticatedArtifact`. Validation is
all-or-nothing per sidecar.

**What validation checks:**
- The JSON is closed and fits the bounds above.
- Every `path` is a document in the paired SCIP artifact, and its `sha256` equals the
  captured document hash.
- Each `uses[i].occurrence` indexes that document's occurrences, its `range` equals the
  occurrence's range, and the occurrence is not a definition.
- Every range is valid, nonempty and lies on UTF-8 scalar boundaries in that document
  version, under the existing #652 and position rules.
- A `source` use's range lies inside its trigger's range.
- Every `trigger` index resolves.
- `kind`, `origin` and `expansion` values come from the closed sets.
- A capped document carries no records.

**What a failure does.** An invalid sidecar is a typed `producer_extension_invalid` failure
of the resident use. The run's existing resident fallback then takes over (`resident:
failed (...)`, then the CLI run), so the published evidence is phase 1's. It is never a
partial extension. A valid sidecar on a batch whose SCIP is invalid fails with the SCIP, as
today.

**Proof identity.** Each record becomes a raw claim with its own `factDigest` and
`capturedProofId`, under the existing `trellis.semantic-fact.v1` and
`trellis.capture-proof.v1` domains. The `semantic_raw_proofs.record_kind` CHECK gains
`useExtension`, `generatedUse` and `generatedMember`.

A `useExtension` claim names the occurrence claim it annotates by that claim's
`capturedProofId`. The pair (occurrence claim, extension claim) is the proof of a producer
call. Phase 1 binds a producer reference to one occurrence claim; a producer call binds to
both claims. The **Proof closure** rule in C1 covers it.

### B3. Storage and deltas

- **Bytes.** Each capture keeps its sidecar bytes beside `binary_bytes`: one new nullable
  column, or a sibling table keyed by `capture_id`. The builder chooses whichever keeps the
  payload lifecycle code smaller.
- **Delta inheritance.** It follows #1656's per-document rule. A re-emitted document takes
  its entry from the delta's sidecar. An inherited document takes its entry from the base
  capture's stored sidecar, re-decoded under the base identity, as `base_artifact_pass`
  re-decodes SCIP.
- **Base selection.** A base without a sidecar cannot be a v2 delta's base. Delta rule 2
  already rejects a base with a different generation runtime, and a new driver hash is a
  different runtime.
- **Copy and witness reuse.** These prove unchanged extension inventory in addition to
  phase 1's reference inventory, or they re-settle.

The derived index is rebuilt, not migrated. The schema takes the **next batch value** for
the database schema at merge. Durable state is unchanged.

## Part C: admission (how call-ness becomes calls, without breaking native calls)

### C1. Producer calls

A **producer call** is a phase-1 producer reference with call proof. It is admitted when
all of these hold:

1. The occurrence is admitted as a producer reference under the unchanged phase-1 rule. That
   means it is in one recorded same-version `reference` gap, has one canonical indexed
   internal target, and no exact native join accepted it.
2. A validated `useExtension` annotates it with `call: true`.
3. Its span is also contained in one recorded same-version **`callee`** gap.

If (3) fails, the occurrence stays a reference. Where native measured a callee, any call
there is native and joins natively. A `call: true` annotation on an occurrence that joined a
native callee adds nothing. The flag never changes a native join, binding, label or count.

**What a producer call is not:** a native `Call`. It has no `occ:v2` ID, no ordinal, no
invocation range, no `regionIds` and no `CallBinding`. The contract-v1 `Call` and
`CallBinding` invariants and the dispatch rules stay exactly as written. A producer call is
stored as the phase-1 producer-reference fact plus a `use` attribute (`call` or `reference`)
and the expansion fields of C2.

**Deduplication.** Phase 1 counts each `(source document, version, span, canonical target)`
once. A producer call and a producer reference at the same key are one row. It is a call if
any proof for it is a call.

**Proof closure.** A producer call's proof table entry closes over both claims:
- `derivedFrom` keeps the occurrence;
- a new `callDerivedFrom` names the `useExtension` claim by `capturedProofId`, record kind
  and `factDigest`.

### C2. Expansion origin and triggers on stored evidence

Every producer reference or call that a validated extension record covers gets:

```
expansion: {origin: "source" | "definitionBody" | "generated",
            trigger: {kind: "macroInvocation" | "attribute" | "derive", range}}
```

- The field is named `expansion`, because phase 1 already projects a capture's
  `generation.origin` as `origin` (`trellisRun`, `ownerPickup`).
- The trigger kinds are the addendum's examples that exist in Rust. `annotation` and
  `decorator` are reserved for other producers.
- References that no extension covers have no `expansion`. That includes every phase-1
  reference from the CLI, a pickup or another producer.

### C3. Generated uses (`definitionBody`, `generated`)

These follow ruling 1. A `generatedUse` is admitted when all of these hold:
- its trigger range lies in exactly one recorded same-version `reference` gap (the
  **anchor**);
- the trigger lies inside no other trigger;
- the target resolves to exactly one canonical indexed internal declaration, or to a
  generated member (C4).

The stored span is the **trigger's range**. It lies inside the anchor and equals it for a
whole-invocation gap. The proof records the anchor gap.

- **Call.** A `call: true` generated use becomes a producer call when the trigger range is
  also inside one recorded `callee` gap. Otherwise it stays a reference.
- **Owner.** The phase-1 rule, applied to the trigger range: the unique innermost measured
  declaration containing it. For a derive or attribute on an item, that is the item, so the
  rows are outgoing from the annotated declaration.
- **Deduplication.** Many generated tokens share one trigger span, so phase 1's key collapses
  them to one row per `(document, version, trigger range, target)`, with `use` as in C1.
- **Origin.** When `source`, `definitionBody` and `generated` evidence meet at one key, the
  row reports the first in that order.
- **Skips.** They are typed exactly as phase 1's: a trigger crossing gaps is
  `CrossesReferenceGap`; a missing or ambiguous target is `MissingReferenceTarget` or
  `AmbiguousReferenceTarget`. An `unresolvedLocal` count is an unlocated skip for the
  trigger's region.

### C4. Generated members

A validated `generatedMember` is stored as a **generated member fact** with:
- document, version and revision;
- the trigger range and the anchor gap;
- symbol, kind and display name;
- the owning declaration: the unique innermost measured declaration containing the
  trigger, which is the annotated item;
- proof.

It is not a native declaration and has no syntax ID. In phase 2 it does three things:
- **(a)** It is a target. A producer use, in a gap or generated, whose SCIP symbol is a
  generated member's symbol resolves to it. The row reports `targetSyntaxId` = the owning
  declaration and `targetMember: {displayName, kind}`. This only adds targets; nothing
  phase 1 resolved changes.
- **(b)** Explore's declaration view lists the owning declaration's generated members in a
  `generatedMembers` group, with trigger and proof.
- **(c)** It counts toward nothing native. Native call bindings, Find, `search_symbols` and
  the rules engine do not see it.

Open question 2 asks whether to go further.

### C5. Completeness where the extension covers a region

This is #1690's item 3. Phase 1 credits a **reference** region when authenticated `Covered`
input and complete reference-use settlement hold. Phase 2 adds credit for **calls** to a
recorded `callee` gap when all of these hold:
- the document's extension is `complete`, not capped;
- every trigger whose range meets the gap has `expansion: "complete"`;
- every occurrence in the gap that descends into an expansion has a `uses` annotation;
- no located skip (phase 1's, or C3's) intersects the gap, and no unlocated one blocks the
  document;
- phase 1's reference credit holds for the same region.

A credited `callee` gap leaves #1674's call `completeness.gapDocuments` for the subjects
it covers. A producer run without a sidecar gives no call credit. Nothing infers call
coverage from a partial run or from an absence of skips.

### C6. Status tallies

- Recovered calls and generated uses leave the opaque counters exactly as phase 1's
  recovered references do.
- Skips stay in their typed buckets.
- `describe`, the scope rows and the CLI and HTTP status gain `producerCalls` beside the
  recovered references, from the same published tallies.

## Part D: reporting and the paging contract

### D1. One ordered stream per relation

Each relation becomes one stream with three segments in this order. Each segment has a total
order:

1. **Native calls,** in #1700's order:
   - incoming: production before test, proximity, path, start, end, call ID;
   - outgoing: path, start, end, call ID.
2. **Producer calls,** in the phase-1 reference order, made total:
   - callers: role, proximity, path, language, start, end, target language, path, ID;
   - callees: path, language, start, end, then the same target keys.
3. **Producer references,** in the same order as segment 2.

After phase-1 deduplication the key `(document, version, span, target)` is unique, so each
segment's order is total. So is the stream's.

### D2. Standalone call lists

`trellis_incoming_calls` and `trellis_outgoing_calls`:

- **Input.** It is unchanged: `offset` and `limit` already exist. `offset` and `limit` now
  count stream rows, not only native calls. `limit` keeps its maximum of 50.
- **Rows.**
  - Native rows stay in `callers` / `calls`, unchanged.
  - Producer-call rows join the same collection as a second item variant:
    `ProducerCallItem` / `CompactProducerCall`. It carries `evidenceTier: "producer"`, the
    phase-1 reference fields, `use: "call"`, `expansion` when known, and its proof ID. It
    has no `callId`, `ordinal`, `binding` or `bindingMatch`. Because they are calls they
    appear with calls and count toward results (ruling 2). Their tier keeps them apart from
    native evidence.
  - Producer references stay in `data.references.items`.
- **Page.** A page holds stream rows `offset .. offset+limit`, fitted to `RESPONSE_BYTES`
  in stream order. `data.page` keeps #1700's shape:
  - `nextOffset` is `offset` plus the rows emitted, whenever `limit` or the bytes cut the
    page, and null at the end;
  - `nextCall` is given when it fits `REQUEST_BYTES`.

  A page can span segments. A page past the native segment has an empty `callers` /
  `calls` native part.
- **Totals.**
  - `data.references.total` and a new `data.producerCalls.total` count their whole segments
    on every page. Phase 1 already counts them in full; the read's deadline bounds the cost.
  - `omitted` becomes "rows of this segment not on this page". Its phase-1 sense, "rows past
    the sample", no longer applies.
  - The native segment still has no total. Its scan stops at the first kept caller past the
    page.
  - To start the producer segments, a page must know the native count. It reads the native
    relation to its end once the offset reaches it. That costs no more than #1700's last
    page.
- **Fit.**
  - Phase 1's separate reference reservation becomes the reservation for the segment
    counters and `page`.
  - Rows are fitted as one prefix. A reference row can now take the place of a later native
    row only on a page where the native segment has already ended.
  - A first row that cannot fit alone fails with bounded-response `range_too_large`, as in
    Explore, never as a zero-progress success.
- **Completeness and labels.**
  - #1700's rules hold for the native segment.
  - `truncated` is true exactly when `nextOffset` is not null.
  - `boundSites` and `unprovenSites` keep their native meaning.
  - Producer calls are counted in `producerCalls.total`, not in native labels.
  - The pinned last-page recount (#1700) covers native sites only. The producer segments are
    always counted whole.

**Stability across a revision.** This uses offsets and the basis pin, not an opaque token.
Nothing in Trellis mints a cursor, and #1700's `nextCall` with `expectedBasis` already gives
stable pages:
- **Pinned.** At a pinned basis the stream is a pure function of the index state and the
  arguments, so pages neither repeat nor skip rows.
- **Moved.** A request whose `expectedBasis` is no longer the admitted head fails
  `revision_conflict`. The client restarts at offset 0.
- **Unpinned.** An unpinned `offset > 0` reads the current basis and is labelled as #1700's
  unpinned pages are.

### D3. Explore

Callers and callees sections already page a flat native-then-reference stream with one
`offset`. They insert the producer-call segment between the two, as typed
`producerCalls` rows. `total` counts all three segments. Nothing else changes:
- `nextOffset`, the end-of-stream and past-total rules;
- the round-robin fit;
- `meta.referenceCoverage` and `meta.referenceProvenance`, whose proof table also closes the
  producer calls.

Native truncation labels still describe only the native subset.

### D4. Call graph

Retained subjects stay as they are: the expanded nodes left after the native fit.

- **Rows.** Producer calls and producer references for those subjects form one stream: in
  subject order, each subject's calls first, then its references. Each row carries
  `subjectSyntaxId`.
- **Traversal.** Producer calls do **not** create nodes or edges and do not traverse in
  phase 2. Native nodes, edges, frontiers, `callSiteCount` and the core and browser graph
  results are unchanged. Open question 1 asks about traversal.
- **Paging input.** Two new inputs: `producerOffset?: UInt` and `producerOnly?: bool`, both
  defaulting to 0 and false.
  - The first page fits the producer stream from `producerOffset` after the native result,
    as phase 1 fits its sample.
  - When it is cut, `data.producerPage: {offset, nextOffset, nextCall?}` gives a `nextCall`
    with the same arguments plus `producerOffset`, `producerOnly: true` and `expectedBasis`.
- **`producerOnly` pages.** Such a page re-runs the graph and its native fit at the pinned
  basis. That fit is deterministic, so the retained subjects are the same. The page answers
  `data.result: null` and gives the whole page to producer rows.
  - `producerOnly` without `expectedBasis` fails `invalid_request`.
  - The page is cut and labelled as D2 describes.

### D5. Catalog and versions

- **Input schemas.** `trellis_call_graph` adds `producerOffset` and `producerOnly`. The
  list tools' inputs are unchanged.
- **Output schemas.**
  - Incoming and outgoing items become `anyOf` native item | `ProducerCallItem` (full and
    compact). They add `data.producerCalls: {total}`.
  - `ReferenceItem` adds `use` and optional `expansion` and `targetMember`.
  - `ReferenceProof` adds optional `callDerivedFrom`.
  - The graph adds `data.producerPage`, and `data.result` becomes nullable.
  - Explore's full schema takes the same DTOs. It stays under the 12,288-byte entry cap
    raised for #1684. If it does not, the builder measures it and asks the supervisor under
    the #1455 catalog ruling.
- **Descriptions.** "References are a bounded sample" becomes "page with `offset`" or
  "page with `producerOffset`".
- **Versions.**
  - `toolVersion`: the **next batch value** the supervisor assigns at merge. Catalog
    fixtures are re-blessed.
  - Database schema: the next batch value for the schema.
  - Batch descriptor: `FORMAT_VERSION` 2.
  - Resident rust-analyzer protocol: 2.
  - Sidecar format: 1.
  - Unchanged: the MCP envelope version, `RESPONSE_BYTES`, `REQUEST_BYTES` and
    `CATALOG_BYTES`.

## Tests

**Driver** (its own CI workflow, `rust-analyzer-driver.yml`), with fixture crates under
`tests/fixtures/scip-rust-analyzer-expansions/`:
- one case per origin: a `macro_rules!` argument call (`source`), a body call to a helper
  (`definitionBody`), and a proc-macro or built-in derive call (`generated`);
- the call flag: path calls, method calls, a constructor, a non-call reference, a macro
  argument used as both a call and a value;
- trigger kinds and ranges: fn-like, attribute, derive, nested macros;
- generated members of a derive;
- `expandError` and `depthLimit`;
- each per-document cap leaves a record-free `capped` document;
- byte determinism;
- harness v4 sidecar equality across full, alone and edit steps.

**Trellis admission** (semantic import and batch store tests):
- sidecar transport: bounds, hash and length mismatch, a missing file;
- each validation failure gives `producer_extension_invalid`, then falls back to a CLI
  publication with phase-1 evidence and no partial extension;
- per origin: admitted with the right span, anchor, owner and `expansion`;
- a call in a `callee` gap is a producer call;
- a call outside any `callee` gap stays a reference;
- an exact native join wins, and the native `Call` / `CallBinding` rows are byte-identical
  with and without the sidecar;
- trigger anchoring: contained, crossing, and outside any gap;
- deduplication across origins and call/reference;
- generated members as targets and their owner;
- typed skips and `unresolvedLocal`;
- delta inheritance of sidecar entries, and the base-without-sidecar rejection;
- rejoin, copy and witness reuse with an extension;
- atomic failure on invalid staging;
- C5 call coverage credit and each blocker;
- CLI, pickup and other-producer batches are unchanged.

**MCP and Explore** (`--test mcp`):
- pages over all three segments neither repeat nor skip at a pinned basis;
- a page spanning segments;
- `revision_conflict` after a revision moves;
- unpinned labels;
- a byte cut, and the zero-progress `range_too_large`;
- `nextCall` fits and the near-cap case;
- segment totals on every page;
- graph `producerOffset` / `producerOnly`: identical retained subjects, `data.result: null`,
  the `expectedBasis` requirement;
- Explore with the producer-call segment;
- closed-schema negatives for the new DTOs;
- catalog re-bless and the Explore entry cap.

**Lanes:** lint, the whole `--lib`, `--test mcp`, the resident rust-analyzer tests
(`tools/resident-ra/test_*.py`) and the semantic import tests, as #1690's acceptance lists.

## Measurements

The supervisor runs these on the host. The implementation supplies the inputs, and no
counts are asserted here.

- **Acceptance: macro-region callers before and after.** Compare the same Trellis commit
  with baseline (phase 1) and candidate binaries, each with a fresh index and the same
  pinned driver inputs. Count:
  - producer calls and distinct callers gained;
  - references reclassified as calls;
  - generated uses and members;
  - documents leaving call `gapDocuments` under the same query corpus.
- **Driver cost.** Full emission time and peak RSS with and without the pass; sidecar bytes;
  per-step delta time on the harness's edit plan.
- **Admission cost.** Lookup steps against the 100,000,000 production limit. Phase 1 met it
  before indexing gaps, so the `callee`-gap containment test must use the same indexed gap
  lookup.
- **Paging.** Bytes per page and pages needed to drain the largest relation in the query
  corpus.

## Amendments the slices will propose

Each is its own file under `docs/amendments/`, with a pointer at the rule it changes:

| Proposed file | Content |
|---|---|
| `local-topology/1690-resident-ra-expansions.md` | Amends the [#1419 resident rust-analyzer driver amendment](../amendments/local-topology/1419-rust-analyzer-resident.md): protocol 2, the sidecar file and its bounds, fallback on an invalid sidecar. |
| `0017-conformance-corpus-storage-and-producers/1690-harness-expansions.md` | Amends the [#1419 delta-mode pin](../amendments/0017-conformance-corpus-storage-and-producers/1419-rust-delta-mode-pin.md): harness v4 sidecar checks before pinning. |
| `contract-v1/1690-producer-calls-and-expansions.md` | Amends the [#1684 contract-v1 amendment](../amendments/contract-v1/1684-producer-references-in-native-gaps.md): producer calls, expansion fields, generated uses and members, extension proof kinds, the descriptor's `extensions`, and that `Call`/`CallBinding` are unchanged. |
| `0019-rust-expression-macro-measurement/1690-expansion-evidence.md` | Amends the [#1684 Decision 0019 amendment](../amendments/0019-rust-expression-macro-measurement/1684-producer-references-in-native-gaps.md): its "supplies no call, expansion origin, trigger or generated member" becomes the C1–C5 rules. |
| `mcp-readonly-pilot-contract/1690-producer-calls-and-paging.md` | Amends the [#1684 MCP amendment](../amendments/mcp-readonly-pilot-contract/1684-producer-references-in-native-gaps.md) (its "Known phase 1 limit"), [#1700](../amendments/mcp-readonly-pilot-contract/1700-call-list-paging.md), #1674's summary and #1584's rows: the stream, rows, graph paging, coverage, catalog and `toolVersion`. |

## Slice plan

Slices 1 and 2 are independent and can run in parallel. Slices 3–6 depend on 2. Slice 4
also needs slice 1's paging, and production use needs the pin from slice 2.

1. **Reference paging (Trellis only).** D1–D5 for the two existing segments: native, then
   phase-1 references. It covers the lists, Explore's unchanged stream and graph
   `producerOffset`/`producerOnly`, with catalog and `toolVersion`. This answers the owner's
   2026-12-14 decision without waiting for the driver.
2. **Driver pass and protocol 2.** `extend.rs`, the sidecar, the bounds, harness v4 and
   driver fixtures. Then a release tag, macOS and Linux qualification and the pin PR.
   Qualification runs for several hours on the Trellis checkout.
3. **Transport and storage.** Protocol 2 on the Trellis side, descriptor format 2,
   validation, per-capture storage, delta inheritance and the schema bump. No new facts are
   published yet. The tests use fixture sidecars and a locally built driver.
4. **Producer calls and expansion fields.** C1, C2 and C6, and the producer-call segment in
   D2–D4.
5. **Generated uses and call coverage.** C3 and C5.
6. **Generated members.** C4: targets and the Explore `generatedMembers` group.

After slice 6, the host measurement runs.

## Alternatives considered

- **Put the data in the SCIP file.** Custom occurrence fields or symbol roles would break
  the harness's byte equality with the CLI, and SCIP has no call role. Rejected.
- **Annotate every occurrence with call-ness.** This would add roughly a million records on
  this checkout for data native measurement already has outside macros. Rejected.
- **Make producer calls native `Call` records.** That would invent occurrence IDs, ordinals
  and invocation ranges, which contract-v1 forbids. Rejected.
- **Opaque continuation tokens.** Nothing in Trellis mints one, and `offset` plus
  `expectedBasis` already gives stable pages. Rejected.
- **Separate cursors for calls and references.** Two cursors per tool, and pages that each
  repeat the other part. Explore already proved the one flat stream. Rejected.

## Open questions for the owner

1. **Graph traversal.** Should a producer call traverse in the MCP call graph, adding nodes
   and edges and spending `maxNodes`/`maxCalls`? It would also need a browser graph
   decision. *Recommendation:* not in phase 2. Show producer calls as per-subject rows (D4)
   and file traversal as a follow-up once the measurement shows how many there are.
2. **Generated members' reach.** Phase 2 uses them as targets and in Explore (C4). Should
   they also be Find-able declarations (`search_symbols`, `declaration`)? Should native
   calls outside gaps, such as `foo.clone()` on a derived `Clone`, bind to them? That second
   change touches native `CallBinding` targets. *Recommendation:* neither in phase 2;
   a follow-up issue.
3. **Graph paging shape.** Use `producerOffset` + `producerOnly` pages (D4), or give no graph
   continuation and point at the standalone tools per subject? *Recommendation:* D4.
4. **Span of generated evidence.** Ruling 1 says generated output "carries the anchor
   range". This design reports the trigger's range, which lies inside the anchor gap and
   equals it for a whole-invocation macro, and records the gap in the proof. Is that right?
   Should a `definitionBody` row also show where the macro definition spells the token, as
   a secondary, display-only location?
5. **Origin vocabulary.** Ruling 3 names `source`, `definitionBody` and `generated`; #1690's
   body lists four values, adding "macro argument". This design uses ruling 3's three,
   where `source` means a token spelled in this document inside the trigger. It puts them
   under `expansion` because `origin` already means the capture's generation origin, and
   puts the trigger kind (`macroInvocation`, `attribute`, `derive`) beside them. Confirm
   the names.
6. **Invalid sidecar.** Fail the resident use and fall back to a CLI run with phase-1
   evidence (B2), or publish the SCIP and drop only the extension? *Recommendation:* fall
   back. It is one existing path, and no unvalidated data reaches the index.
7. **Call completeness.** C5 lets extension-covered `callee` gaps leave #1674's **call**
   `gapDocuments`. Phase 1 deliberately left call completeness alone. Confirm that #1690's
   item 3 includes it.
8. **`limit` semantics.** `limit` and `offset` count stream rows (native and producer
   rows), not only native calls. Confirm.
