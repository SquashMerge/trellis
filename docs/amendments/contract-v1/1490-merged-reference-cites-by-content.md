# Amendment (#1490): a merged reference cites its claim by content

- **Issue:** [#1490](https://github.com/SquashMerge/trellis/issues/1490); found by [#1485](https://github.com/SquashMerge/trellis/pull/1485) ([#1417](https://github.com/SquashMerge/trellis/issues/1417))
- **Owner ruling:** option 1: a merged reference cites the claim with the smallest factDigest, which depends only on content; the bar for resident deltas is that a delta stores exactly the admitted evidence a full run would (owner, 2026-12-02, on #1485)
- **Date:** 2026-12-02
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-02 ruling on #1485 (option 1).
- **Amends:** [Records and bindings](../../semantic-evidence/contract-v1.md#records-and-bindings)

When several captured occurrence claims of one document settle into one native reference, for
example a symbol with several declarations or a member read through a union, they merge into
one `Reference` row over the union of their targets, roles and site. That row's `provenanceId`
cites the merged claim with the **smallest factDigest**, and among equal digests the smallest
captured proof ID. The factDigest depends only on the claim's content (record kind, document,
position encoding, range, enclosing range, symbol, roles and syntax kind), never on the
artifact, so the same SCIP content gives the same admitted references from any artifact: a
#1416 delta and a full run at the same capture, or two full runs.

This replaces the earlier rule, under which the row cited its claim with the smallest captured
proof ID. That ID hashes the artifact, so the cited proof, and with it the admitted evidence,
followed the artifact. The rule holds in the streaming and the in-memory join alike. The
join-inputs digest (Decision 0021 D4) covers the join's modules, so stored payloads re-key once;
indexes are derived state and are rebuilt, not migrated.
