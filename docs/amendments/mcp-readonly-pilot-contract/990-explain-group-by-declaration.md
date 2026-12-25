# Amendment (#990): group explain references by declaration

- **Issue:** [#990](https://github.com/SquashMerge/trellis/issues/990)
- **Owner ruling:** none; proposed
- **Date:** 2026-12-05
- **Ratification:** Ratified by the supervisor on 2026-12-09 under the owner's amendment-ratification delegation (2026-11-08), as with #991 (#1568): the owner approved building #990 when assigning it to trellisbot (2026-12-06). Text cleared by Prime at bd33777a (PR #1543). Follow-ups, not blockers: [#1621](https://github.com/SquashMerge/trellis/issues/1621) (nearest-owner attribution), [#1622](https://github.com/SquashMerge/trellis/issues/1622) (full `tools/call` schema test), [#1593](https://github.com/SquashMerge/trellis/issues/1593) (deadline)
- **Amends:** [Architecture references and reviewed rules (#129)](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129); [Amendment (#985): explain's `limit` reaches the pair's sites](../../mcp-readonly-pilot-contract.md#amendment-985-explains-limit-reaches-the-pairs-sites)

Review requirements (not an owner ruling): [declaration grouping review](https://github.com/SquashMerge/trellis/pull/1543#pullrequestreview-6205408803).

The catalog-visible input/output additions in this amendment use `toolVersion`
**52**. Schema version remains 1. Default-mode responses remain unchanged.

## Group explanation references by declaration

Add `"groupBy":"declaration"` to an existing `trellis_rules_explain` request
(`schemaVersion`, `rule`, `target`, and the instance's non-null `destination`,
copied from check). Omit `groupBy` for the unchanged response and behavior.
The opt-in response adds `data.groupBy:"declaration"` and
`declarationGroups` to each selected production/test instance. It does **not**
select additional instances or destinations: destination identity and layer stay
on each group, so evidence from different destinations is never conflated.

Counts use **all selected reference evidence before sampling**, not the bounded
`evidence` array. The grouped read replays the admitted indexed snapshot rather
than using the architecture core's bounded witnesses; normal work budgets still
apply and a budget failure is an error, never partial counts. No live source
scan or regex attribution is used.

Ownership reuses the reference pipeline's indexed declaration intervals: choose
the smallest enclosing byte range, preferring a non-module declaration, then the
deepest ancestor chain on ties. Indistinguishable tied owners are unknown.
Thus nested declarations get their own references, exactly once, never also on
their ancestors. Unknown/missing ownership and file modules go into an explicit
`attribution:"file", declaration:null` bucket per source document.

*Amended by [#1621: nearest eligible declaration ownership](1621-nearest-eligible-owner.md).*
*Amended by [#1703: a `#[path]` module site is grouped under its `mod` declaration](1703-path-mod-attribution.md).*
*Amended by [#1903: Explore's rule `instance` takes `groupBy` too](1903-explore-homes.md#sums-by-declaration).*

Named groups include syntax ID, stable lookup key when available, display and
qualified names, document identity, byte range (end-exclusive) and 1-based
inclusive declaration lines. Same-named methods remain separate by syntax ID.
Syntax IDs identify declarations in the indexed revision; stable lookup keys are
the cross-revision navigation identity when available.

Each group reports `referenceCount` and `kindCounts` (`call`, `type`, `import`,
`reference`) for its instance's destination/layer. Group order is reference count descending, then source range start ascending,
then syntax ID, with canonical document identity as a final total-order fallback.
File/unknown buckets follow known source positions on equal counts.
In grouped mode, `offset` (default 0) indexes this order independently in each
selected instance; it never skips the instance itself. `limit` still bounds
per-instance evidence samples (default 5, maximum 50) and, when supplied, also
bounds groups per instance, capped at 20. When omitted, the group limit is 20.
Each `declarationGroups` includes `offset`, nullable `nextOffset`, `groupLimit`
(the hard cap of 20), `totalGroups`, `referenceCount`, `omittedGroups` and
`omittedReferences`. Omission counts include everything outside that page.
`data.page.total` is the largest `totalGroups` among the selected rows;
`data.page.nextOffset` continues while any row has more groups. Keep the same
rule, target, destination and `limit`, and use the returned `evidenceBasis` as
`expectedBasis` to pin continuation. An offset past `data.page.total` fails with
`range_too_large`. The original rows, evidence and package descriptors come
from the default evaluation and are not sliced at a group offset.
Non-reference declaration evidence contributes no references
and yields zero groups. A site associated with multiple destinations counts in
each applicable instance, exactly as in ungrouped rule evidence.

Example grouped response **fragment**, for a selected file/destination pair
with two calls in one method and one file-level import:

```json
{
  "groupBy": "declaration",
  "instances": [{
    "referenceCount": 3,
    "declarationGroups": {
      "groups": [{
        "attribution": "declaration",
        "document": {"sourceSetId":"checkout","language":"rust","path":"src/store.rs"},
        "declaration": {
          "syntaxId": "method-syntax-id",
          "stableLookupKey": "src/store.rs::Store::save",
          "name": "save",
          "qualifiedName": "save",
          "document": {"sourceSetId":"checkout","language":"rust","path":"src/store.rs"},
          "range": {"start":40,"end":160},
          "lines": {"start":4,"end":8}
        },
        "destination": {"sourceSetId":"checkout","language":"rust","path":"src/db.rs","sid":"sid:v1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
        "destinationLayer": "database",
        "referenceCount": 2,
        "kindCounts": {"call":2,"type":0,"import":0,"reference":0}
      }, {
        "attribution": "file",
        "document": {"sourceSetId":"checkout","language":"rust","path":"src/store.rs"},
        "declaration": null,
        "destination": {"sourceSetId":"checkout","language":"rust","path":"src/db.rs","sid":"sid:v1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
        "destinationLayer": "database",
        "referenceCount": 1,
        "kindCounts": {"call":0,"type":0,"import":1,"reference":0}
      }],
      "groupLimit": 20,
      "offset": 0,
      "nextOffset": null,
      "totalGroups": 2,
      "omittedGroups": 0,
      "referenceCount": 3,
      "omittedReferences": 0
    }
  }]
}
```


## Display names and failures

Unnamed impl ancestors currently contribute no type name to `qualifiedName`;
`syntaxId` and `stableLookupKey`, not that display name, distinguish methods.
Count reconciliation failures currently use
`store_unavailable: incomplete grouped rule evidence`; this is a failed complete
projection, never a valid partial or zero answer and not proof of index damage.
Existing typed request, stale-pin, deadline, response-size and `bounded_work`
failures remain in force. Unsupported `groupBy` values fail `invalid_request`.

## Follow-ups

Count/position/identity ordering and reachable group pages are implemented.
The desired attribution is the nearest enclosing
callable/type/item rather than parameter/local/field owners. The current range
rule above still describes implementation behavior until that change lands
([#1621](https://github.com/SquashMerge/trellis/issues/1621)).
The core-tally/deadline improvement is deferred to [#1593](https://github.com/SquashMerge/trellis/issues/1593)
and is not a ratification blocker here: very large files may return typed
`deadline_exceeded`. Full MCP tools/call schema coverage is tracked in
[#1622](https://github.com/SquashMerge/trellis/issues/1622).
