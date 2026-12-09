# Amendment (#1611): a shared symbol key is restored once it becomes unique

- **Issue:** [#1611](https://github.com/SquashMerge/trellis/issues/1611)
- **Owner ruling:** owner, 2026-12-08, when ratifying #1609 ([#1602](https://github.com/SquashMerge/trellis/issues/1602)): "if one of the sources is deleted and the symbol is now unique we should re-import it. If that takes a full index then we should do that." Recorded in [#1611](https://github.com/SquashMerge/trellis/issues/1611)
- **Date:** 2026-12-08
- **Ratification:** Ratified by the owner's ruling of 2026-12-08
- **Amends:** [#1602: Lifetime across rejoin](1602-shared-symbol-keys.md#lifetime-across-rejoin), [Decision 0002: per-document enforcement (#567)](../../semantic-evidence/decisions/0002-publication-rejoin.md#amendment-per-document-enforcement-and-the-identical-version-restored-source-567-owner-ruling-2026-11-01)

This replaces #1602's "Lifetime across rejoin" paragraph. It narrows Decision 0002's "a
rejoin mints no new key" (#567) to the witnessed rejoin, which is unchanged.

**Lifetime across rejoin.** A rejoin decides the shared set over the claims its destination
keeps: the captured claims of the documents whose bytes are unchanged at the destination. A
deleted or edited document's claims no longer count. An unchanged document's claims still
count when the document is ineligible at the destination, so only a source change moves the
set. The original import keeps every claim, so its set is #1602's.

By #1602's rule (one claim in its namespace, and no global claim beside another), a key the
original shared that has exactly one kept claim is an ordinary key at that destination. Its
`Symbol` row is published from that claim and retargeted like any other key's row. Its
document no longer reports `duplicate_symbol_key` for it, and its uses bind as any key's do. A
key with two or more kept claims stays left out. A remaining document that states conflicting
kinds for the key gives two claims, so that key stays left out too, and its kind stays
unproven under #1602's kinds rule.

**Which path restores it.** FULL publishes the restored key. The witnessed rejoin copies the
original's rows, which leave the key out, and it still mints no key. So the witness declines.
Each import retains the claims of its shared keys (symbol, namespace and document, in
`semantic_raw_shared_keys`). After the source manifest check, the witness authority counts,
for each shared symbol, the claims whose document keeps its captured bytes at the destination.
When a key would have exactly one, the witness takes FULL, counted as a fallback with the
reason `shared_key_restorable`. A shared symbol with more retained claims than one bounded step reads
(64) also takes FULL, with the reason `shared_key_check_bound`, so the check never holds a
catch-up unit for a batch-wide symbol (#620). Otherwise both routes keep the same set and stay equivalent.
FULL validates the whole combined output, so the restored key's uniqueness is checked again
before anything publishes. A document's stored payload is reused only for the same restored keys: they are
part of its payload key, so a payload written without the key never stands in for one with it.
A delta's inherited document takes them from its base's retained claims, whichever batch keys
its payload.

**When the key is shared again.** Once a deleted or edited claim's document returns to its
captured bytes, the key is shared again and the witnessed route applies. A witnessed S does not
copy a payload that restored a key the original shared: that document settles from the original
import instead, which leaves the key out and keeps its original captured-diagnostics flag, as
FULL does.

**Until it publishes.** Before the catch-up S publishes, the documents keep their previous
evidence under the older-basis projection, which leaves the key out. S publishes atomically.
The restored row is evidence from the original capture at a destination whose producer
documents changed, so under freshness rule 2 its provenance is `possiblyStale`, as any
rejoined row there is. A later producer run imports a new artifact, which decides its own
shared set.

**Cost.** Every catch-up of that producer takes FULL while a restorable key's other claims stay
deleted or edited, until a producer run replaces the artifact. The owner accepted that cost.
