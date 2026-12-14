# Amendment (#1656): a delta copies its unaffected inherited documents from the head

- **Issue:** [#1656](https://github.com/SquashMerge/trellis/issues/1656), [#1665](https://github.com/SquashMerge/trellis/issues/1665)
- **Owner ruling:** the #669 H1 copy ruling extends to delta imports. An inherited document that the delta cannot affect keeps the head's tuple instead of being settled again, and equality with FULL is the oracle (owner approval 2026-12-11, supervisor relay)
- **Date:** 2026-12-11
- **Ratification:** Ratified by the supervisor on 2026-12-12 under the owner's amendment-ratification delegation (2026-11-08). The copy rule records the owner's 2026-12-11 approval extending #669 H1 to delta imports. The base-key rule (#1665) and the bounded optional analysis are more conservative than before and are required by the ratified #1416 equality-with-FULL rule. Text cleared by Prime at 776c3d1e (PR #1664)
- **Amends:** [#1416: delta batches and inherited documents](1416-delta-batches.md#amendment-1416-delta-batches-and-inherited-documents), [#1416: reuse within a delta](../0021-shared-semantic-payloads/1416-delta-reuse.md#amendment-1416-reuse-within-a-delta)

The join of a [delta batch](1416-delta-batches.md) still computes FULL over the effective batch.
What changes is that a document whose output cannot differ from its head tuple is not settled
again. Like S's copies under #669 H1, its manifest row names the payload the head already
publishes. The payload's rows are not read or written: they were validated when that payload was
published, and reads trust them (#261).

**Which documents are copied.** An inherited document is copied when all of these hold:
1. **The head serves its tuple.** The head projection for the producer serves the tuple, which is
   not pending. The tuple names a keyed payload of the delta's base batch, written by the running
   build's join inputs at the document's current version.
2. **S's copy conditions hold.** The tuple omits no association, is no unavailable S's failure
   and restores no shared key.
3. **It names only inherited documents.** Every document the payload's rows name is also
   inherited by the delta.
4. **The payload has a settlement record.** The record holds the document's eligibility row and
   report contribution, and is stored with the payload when it is written. That document settled.
5. **None of its claims names an affected symbol.** An affected symbol is one that a document the
   delta does not inherit gives presence to, through a definition occurrence or symbol
   information, in its base copy or its delta copy. Discovery reads each claim's raw fact whole.

*Amended by [#1684: require unchanged reference inventory, skip outcome, owner and target dependencies, and destination selection before copying](1684-producer-references-in-native-gaps.md#settlement-and-publication).*

**When nothing is copied.** The delta's join copies nothing when any of these holds:
- a document the delta does not inherit was admitted under a cap or read as a placeholder at
  either capture, which would change a language-wide fact the settlement reads;
- the base copy of such a document could not be read (every base artifact is read for the
  presence of the documents it no longer contributes, including an artifact the delta inherits
  nothing from);
- discovery gives such a document a definition or method row under a symbol that the copy scan
  did not check;
- the join is not the fused, shared-pin walk.

Every other document is settled as before.

**Base keys.** An inherited document's base key (the
[R1](../0021-shared-semantic-payloads/1416-delta-reuse.md) rule) names its dependency terms. It
does not name the presence of a symbol its claims only reference. So when the delta changes such
a presence, the document can settle differently while its base key still matches. An inherited
document whose claims name an affected symbol is therefore **affected**: it is settled and keyed
by the delta, and never reused by its base key. The marking is stored with the delta, so this
holds in the import and in every later settlement of the delta's effective batch, S's included
(#1665).

When the delta's join cannot bound what it changed, every inherited document is affected. That is
when any of the "nothing is copied" conditions above holds, or when the copy analysis does not
finish within its own allowance. The copy analysis is the old-presence read and the symbol set.
That analysis is optional work, kept apart from the batch's admission and join budgets, so it
never fails a delta that fits them. Its scratch lives in memory, never in the stage's files, and
its own allowance bounds it. SQLite enforces that bound as the scratch's page cap, and a write past
the cap is refused mid-statement. Then the analysis gives up and writes nothing more: nothing is
copied, and every inherited document is affected. With the analysis on, the stage
never holds more than with it off. A copied document writes one row in place of its settled
rows. Unaffected settled documents keep the R1 rule.

**What a copy records.** A copied document's freshness is computed as for a settled one, by the
same rule, against the delta's capture N. Its coverage row is the head tuple's. It adds the same
`w_docs` row and the same report tally as settling it again would. The settlement record supplies
both, and a copied document's record is its payload's.

*Amended by [#1684: copy producer reference facts and region proof together, or re-settle](1684-producer-references-in-native-gaps.md#settlement-and-publication).*

**The oracle.** The delta's published evidence must equal a full import of the same capture,
under the [#1416 comparison rule](1416-delta-batches.md), with copying in effect. A delta
that copied a document whose FULL output differs from its head tuple fails that harness.
