# Amendment (#1690): the resident rust-analyzer driver's expansion sidecar

- **Issue:** [#1690](https://github.com/SquashMerge/trellis/issues/1690)
- **Owner ruling:** extend the resident rust-analyzer driver to emit call-ness, expansion origin, triggers and generated members, bounded and versioned, following #1419's pin and release flow (owner, 2026-12-13, on [#1690](https://github.com/SquashMerge/trellis/issues/1690)); the design, accepted with the owner's rulings of 2026-12-16/17 on [#1728](https://github.com/SquashMerge/trellis/pull/1728)
- **Date:** 2026-12-13
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660)

This amends [#1419: rust-analyzer's resident row runs the released driver](1419-rust-analyzer-resident.md).
It records what slice 2 of the design (`docs/design/1690-producer-callness-and-reference-paging.md`,
sections A1 to A3) builds into the driver, and how it refines A1. The Trellis reader (B1 to B3), the
fallback routing and the activation (D5) are not changed here: they land with the reader and the
pin.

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
