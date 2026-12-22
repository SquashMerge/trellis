# Amendment (#1690): producer calls inside native call gaps

- **Issue:** [#1690](https://github.com/SquashMerge/trellis/issues/1690)
- **Owner ruling:** extend the resident rust-analyzer driver to emit call-ness, expansion origin and triggers (owner, 2026-12-13, on [#1690](https://github.com/SquashMerge/trellis/issues/1690)); the design, accepted with the owner's rulings of 2026-12-16/17 on [#1728](https://github.com/SquashMerge/trellis/pull/1728). This is slice 4 of that design: C1, C2 and C6.
- **Date:** 2026-12-21
- **Ratification:** Ratified by the supervisor on 2026-12-21 under the owner's amendment-ratification delegation (2026-11-08); it implements slice 4 (C1, C2, C6, and D1–D5 for producer calls) of the owner-approved #1690 design; the sentences on code that an inactive `#[cfg]` removes and on a macro defined twice were ratified the same way on 2026-12-22.
- **Amends:** [#1684 admission and proof](1684-producer-references-in-native-gaps.md#admission-and-proof), [#1690 the descriptor's expansion extensions](1690-producer-calls-and-expansions.md#amendment-1690-the-descriptors-expansion-extensions), [Measured anchor joins](../../semantic-evidence/contract-v1.md#measured-anchor-joins)

#1684 admits a proved producer use inside a native `reference` gap and says nothing about
whether it is a call. A batch with a validated expansion sidecar can now say that. Generated
uses and generated members come in later slices of the design.

## Use extensions

- **The claim.** Staged admission writes one raw claim of kind `useExtension` for each
  occurrence that the validated sidecar annotates and that admitted an `occurrence` claim.
  Its fact is `{occurrence, call, expansion}`, where `occurrence` is the annotated claim's
  fact digest. Its capture proof ID also covers the sidecar's SHA-256 and its artifact's
  ordinal.
- **Identical occurrences.** Annotations of occurrences that share one claim give one
  `useExtension`: a call before a reference, then the smallest fact digest.
- **What it changes.** A `useExtension` claim admits nothing by itself. It changes no claim
  count, observed role, skip or coverage state. A capped document's uses are left out with its
  occurrences.
- **Every admission path.** Full, streamed, delta and witnessed admission use the same claims.
  Catch-up from a stored capture reads the stored sidecar, checks its length and hash, and
  validates it again before it stages the uses.

## Producer calls

A fact that #1684 admits is a **producer call** when all of these hold:

1. a `useExtension` claim of its winning occurrence says `call: true`;
2. no exact native join exists, since those still run first;
3. its span is fully contained in one recorded `callee` gap of the same document version.
   An unavailable call family, or the union of adjacent gaps, does not prove that.

Otherwise it stays a producer reference. The fact gains:

- **`use`**: `call` or `reference`;
- **`expansion`**, when the occurrence is annotated: its `origin` (`source`,
  `definitionBody` or `generated`) and its `trigger`, which is the `kind`
  (`macroInvocation`, `attribute` or `derive`) and the source range of the construct that
  expanded;
- **`extensionDerivedFrom`**, naming the `useExtension` claim. It and `derivedFrom` are one
  proof unit, and settlement requires both raw claims.

A producer call is not a native `Call`. It has no call ID, ordinal, invocation range or
`CallBinding`, and native `Call`, `CallBinding` and coverage records are unchanged.

**One build.** It says what rust-analyzer resolved in the one effective build its driver
analysed, which has `cfg(test)` on. For a file it loads more than once, such as one that a
library and a binary share, that is one of the readings only. It says nothing about any other build.
The analysed build may not contain the call. A macro's argument or body can hold code that an
inactive `#[cfg]` removes; rust-analyzer still resolves names there, and its sidecar doesn't mark
them as removed.
When a file defines a `macro_rules!` name more than once, rust-analyzer can expand an invocation
with the wrong definition, so a row can name a function that invocation doesn't call. Check the
source before relying on such a row.

**One winning proof.** All of a fact's fields come from one proof. Within a producer the order
is: a call before a reference; then origin `source`, `definitionBody`, `generated`, and an
unannotated use last; then #1684's smallest fact digest and captured proof ID.

**Completeness.** Under this amendment a producer call earns no call-coverage credit. The
design's C5 stays unbuilt: it removes no gap, changes no completeness `status`, count or cause,
and proves nothing about the rest of its gap. This limits #1690 only; a later ruling, such as
the one on [#1789](https://github.com/SquashMerge/trellis/issues/1789), may give it a part in
completeness.

*Amended by [#1690: uses a macro expansion generates are producer uses too](1690-generated-uses.md#generated-uses).*

## Tallies and storage

- `producerCalls` counts the producer calls of the selected complete and partial tuples. It is
  beside `bound`, `unresolved` and `noEvidence`, which still partition the measured calls and
  leave producer calls out. A producer call leaves `opaqueSkips` as #1684's references do.
- The payload stores that count, and each stored producer use whether it is a call, written in
  the payload's own transaction. The database schema is **61** (the supervisor assigns the
  final value at merge). Older indexes are rebuilt, not migrated.
