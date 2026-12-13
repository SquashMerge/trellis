# Amendment (#1585): declarations-only class diagrams

- **Issue:** [#1585](https://github.com/SquashMerge/trellis/issues/1585)
- **Owner ruling:** [#452](https://github.com/SquashMerge/trellis/issues/452), restated in [#512](https://github.com/SquashMerge/trellis/issues/512): draw class relationships only from semantic proof; keep syntax-only hints stored but undrawn.
- **Date:** 2026-10-29
- **Ratification:** Ratified by the supervisor on 2026-12-13 under the owner's amendment-ratification delegation (2026-11-08): it records the owner's #452 ruling (restated on #512) that class edges need semantic proof and syntax hints stay stored but undrawn. Text cleared by Prime at 0c8b0bea, plus the API-example fix (PR #1627)
- **Amends:** [Class diagram slice](../../class-diagram-contract.md#class-diagram-slice)

This supersedes the original contract's scoped candidate matching, one-hop expansion and
placeholder targets, related-class chooser, and dashed syntax-candidate edges. It documents
the declarations-only implementation, without changing the renderer, catalog storage, or API.
The [Decision 0004](../../semantic-evidence/decisions/0004-compositional-class-catalog.md)
per-file extraction and per-revision composition rules still apply; composition does not prove
class relationships.

- **Catalog:** Recorded relation kinds include `extends`, `implements`, `field`, `parameter`,
  `returns` and Rust `derives`. These are terminal source hints: `unmatched`, with no target
  or candidate IDs. Member type hints can appear as text on cards. A syntax-only hint does
  not open another class or become a separate hint node.
- **API:** For `GET /api/classes`, this supersedes the legacy `revision=N` pin spelling.
  Pass `indexGeneration` and `indexRevision` together or omit both; `revision` is rejected.
  `POST /api/class-diagram` uses an `expectedRevision` index pin (`indexGeneration`
  and `indexRevision`). A class seed or a method with an indexed enclosing class selects the
  focus. `expanded` accepts up to 12 explicitly requested declarations, not graph roots.
  The response contains at most 24 declaration nodes and an empty `edges` array. The accepted
  `includeHierarchy` and `includeUnmatched` flags do not add nodes or edges. Existing bounds,
  truncation notices, and snapshot guards remain applicable.
- **UI:** Start with a focused declaration. **Show all returned classes** reveals the other
  declarations already in the response, not relatives inferred from that focus. **Focus this
  class**, member navigation and **Read class source** remain available; **Show related classes**
  does not. **No proven class relationships** explains that no hierarchy or type target is inferred.
- **Future edges:** Any class relationship drawn in a future slice must have semantic proof
  of the relationship and its endpoints. Syntax-only hints never draw edges, dashed or otherwise.

The [#1576 palette amendment](1576-squashmerge-palette.md) is unchanged.
