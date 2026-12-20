# Amendment (#1690): the resident rust-analyzer driver's expansion sidecar

- **Issue:** [#1690](https://github.com/SquashMerge/trellis/issues/1690)
- **Owner ruling:** extend the resident rust-analyzer driver to emit call-ness, expansion origin, triggers and generated members, bounded and versioned, following #1419's pin and release flow (owner, 2026-12-13, on [#1690](https://github.com/SquashMerge/trellis/issues/1690)); the design, accepted with the owner's rulings of 2026-12-16/17 on [#1728](https://github.com/SquashMerge/trellis/pull/1728)
- **Date:** 2026-12-13
- **Ratification:** Ratified by the supervisor on 2026-12-20 under the owner's amendment-ratification delegation (2026-11-08). It implements the owner-approved #1690 design (slice 3, D5), and Prime2 cleared the source at 23c9545f.
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660)

This amends [#1419: rust-analyzer's resident row runs the released driver](1419-rust-analyzer-resident.md).
It records what slice 2 of the design (`docs/design/1690-producer-callness-and-reference-paging.md`,
sections A1 to A3) builds into the driver, and how it refines A1. The Trellis reader, the fallback
routing and the activation (B1, B1a, B2 and D5) land with slice 3, as
[the reader](#the-reader-slice-3) records below.

- **Protocol 2.** Each `full` and `delta` request names a sidecar path, `out/<id>.rax.json`,
  validated like `output`. `ready` announces sidecar format 1, and `done` gives the sidecar's
  byte length and SHA-256. The SCIP output is unchanged and stays byte-identical to the CLI's. A
  delta's sidecar holds exactly the documents in `emitted`.
- **Triggers (A1).** These are inventoried:
  - every source macro invocation, as `fnLike`, from its path to the end of its token tree;
  - every attribute macro on an item, as `attr`;
  - every path of a direct `#[derive(...)]`, as `derive`.

  **Stacked attribute macros** are separate triggers. Each one's range is its own attribute, and
  each owns only the output of its own expansion. rust-analyzer expands the first attribute on
  the source item, and each later one inside the expansion of the one before.
- **Ownership (A1, refined).** A1's "outermost source-level trigger of its `MacroCallLoc` chain"
  is refined:
  - A macro call that an expansion introduces belongs to the trigger that expanded it.
  - A source-level trigger that another trigger's expansion re-emits exactly owns its own
    expansion. One example is a call inside an attribute macro's item; another is a later
    stacked attribute. It is reached through its exact counterpart in that expansion.

  So each source region is accounted once, by its own trigger.
- **Nested completion fails closed (C5 clause 3).** A trigger whose expansion re-emits another
  source-level trigger is recorded `complete` only when that trigger is complete. Otherwise it
  takes that trigger's status. Their ranges are disjoint, so a reader cannot rebuild this from
  containment. The driver carries it in the parent's status.
- **Built-in derives** (`Debug`, `Clone`, ...) have no syntax expansion in rust-analyzer:
  - their members are the methods of the derived impl, with the ADT as parent;
  - their calls are not observable, so the trigger is `unobservable`;
  - any trigger whose expansion holds a built-in derive is at least `unobservable`.

  `unobservable` is never `complete`: an absence of observed uses is not a proof of zero calls,
  and such a region earns no call coverage.
- **Scope: `cfg_attr` derives.** A derive inside `#[cfg_attr(..., derive(...))]` is not
  inventoried in this phase, whether its predicate is active or not. It has no trigger and no
  records, so its region earns no credit. A trigger whose expansion emits a `cfg_attr` derive
  does not walk it either, so that trigger is at least `unobservable`. An omitted trigger is never evidence of an empty
  expansion. SCIP can still resolve the derived member, as in `Conditional.describe()`; the
  sidecar records no evidence for it.
- **Unrepresented invocations (A1, C5).** Each trigger counts `unrepresentedCalls`: every
  call or method call in its walked expansions, the expansion's root included, whose callee
  has no name that classifies to a definition. A closure literal called in place,
  `(|| {})()`, is one example. Such an invocation adds no use or generated record, so a
  region is call-free only when this count is 0.
- **Bounds (A3).**
  - Depth 16 (`depthLimit`), and 4,096 expansions per trigger (`capped`).
  - Per document: 10,000 triggers, 1,000,000 expanded tokens, 50,000 `generated` records and
    10,000 `members`. Over any of these, the document is `capped:<bound>` and has no records.
  - The trigger bound is checked while the inventory is taken, before any trigger is resolved
    or expanded.
  - Every expansion is admitted against the depth and expansion bounds before it is
    requested. That covers a trigger's own roots (each exact re-emitted copy counts) as well
    as nested expansions. One over a bound is never requested, and the trigger records
    `depthLimit` or `capped`. A derive attribute, at the source or nested, is charged for all
    of its paths, because expanding it expands them all.

## The reader (slice 3)

- **Protocol 2 on the Trellis side.** rust-analyzer's resident row speaks protocol 2; every
  other driver keeps protocol 1. Its ready line must announce sidecar format 1, every request
  names `out/<id>.rax.json`, and every `done` reply must echo the sidecar's length and SHA-256;
  any other reply carries no echo. A protocol-1 rust-analyzer driver is refused at its ready
  line, so it never runs against this reader.
- **Before acceptance (B2, point 1).** After the echoed texts are checked, the run reads the
  sidecar, checks it against its echo, and validates it against the artifact the driver wrote
  and the texts it echoed, with the same validator staged admission uses. A `done` reply
  without its echo, a missing sidecar, one that differs from its echo and one the validator
  refuses are each `extension_invalid`: the server is failed and discarded, the handoff
  directory is cleaned, and the run records `resident: extensions invalid (<detail>)` and runs
  its batch command once. No pending request names the refused output. A nested root's
  session validates its own sidecar the same way before its part is accepted; a refused one
  sends that root to its one-shot run.
- **One budget per run (B2).** All of a run's sidecars share one budget: their bytes (the
  extension bound, 128 MiB), their records (the staged-row bound) and the live memory their
  decoded form holds (the batch live budget). Each part is charged from its bytes before it is
  decoded or kept: the root's and each nested session's sidecar when it is validated, and a
  cache hit's stored sidecar, which is not even read when it is larger than what is left. A
  nested part's kept entries hold their live memory for as long as they are kept, and the
  batch writer reserves its decode of the root's entries and its output, measured first and
  written once, before it makes them. A refused part charges nothing. A root sidecar over what
  is left fails the resident use, which falls back once; a nested part over it fails its root,
  as a part over the artifact bound does. When the omission retry drops the nested roots'
  entries, their live memory is returned; their bytes and records stay charged, as work done
  on input already read, and the retry admits no new nested input. Staged admission keeps its own
  budget of the same bounds over the batch's sidecar and the delta base's re-decoded entries.
- **Provenance (B1a).** Only a validated handoff makes the root's entries `resident`: the run
  carries the sidecar it validated to batch writing. Nothing on disk does, so a root that ran
  its batch command contributes `bare` entries.
- **The batch's sidecar (B1a).** The validated sidecar moves into the run beside its artifact.
  When the batch has a part with a sidecar, Trellis writes one sidecar for the batch's whole
  artifact beside its snapshot, with one entry per document, in the artifact's order, each
  naming its part: `resident` (the root's or a nested session's), `cache` (a nested cache hit
  stored with entries) or `bare` (a record-free entry, status `none`, for a document whose part
  has none: a one-shot root, a cache hit stored without entries, or the root when it ran its
  batch command). A document of the root's resident part never becomes `bare`. Nested paths
  are rewritten, and a dropped copy drops its entry, as #1636 does for SCIP documents; the
  omission retry drops the omitted roots' entries with their documents and never falls back.
  A batch with no such part writes no sidecar and no `extensions`, except a delta on a base
  that has one: it writes one, with `bare` entries for its documents of parts without one, so
  that its inherited documents keep the base's entries.
- **The nested cache.** Each entry records its sidecar format: `rax:1`, with the root's entries
  stored under the same write as its output, or `bare`. A `rax:1` hit gives `cache` entries, a
  `bare` hit gives none, and an entry that records no format is a miss.
- **Deltas.** A driver that writes sidecars asks for a delta only on a base whose descriptor
  has extensions; otherwise the use is full, `resident: full (base has no expansions)`.
- **Activation (D5).** This reader lands with the pin of the protocol-2 driver
  `ra-driver-fbfc9b88f77b` and the driver sources it was released from, so the source-hash
  test stays green. Until a target's harness-version-4 record passes, the pin's qualification
  does not pass for it, and that target keeps `rust-analyzer scip`.
