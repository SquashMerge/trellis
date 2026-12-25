# Amendment (#1903): sums by declaration in Explore, and external callees stay named

- **Issue:** [#1903](https://github.com/SquashMerge/trellis/issues/1903)
- **Owner ruling:** on 2026-12-24 the owner decided to keep two answers of the removed tools: the names of external callees, which Explore already gives in compact and in full answers, and a rule's references summed by declaration, with an optional `groupBy` in `instance` ([ruling](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8052587092))
- **Date:** 2026-12-24
- **Ratification:** ratified by the supervisor under the owner's delegation, 2026-12-24; clarified 2026-12-25: `groups` is absent when empty; the owner decided to [keep both answers](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8052587092) and approved [one destination per grouped call, as today](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8052728976). External callees needed no change ([correction](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8054874567)).
- **Amends:** [#1584 metadata](1584-explore.md#exact-metadata-and-closure), [#1705 rule targets](1705-explore-rule-targets.md#rule-targets), [#990 grouping](990-explain-group-by-declaration.md#group-explanation-references-by-declaration)

## External callees

A `callees` section names a callable's external calls among its other calls, in call order, in
compact and in full answers. A compact row has `disposition:"external"` and the external symbol
in `target`; a full row has it in `binding.declaredTarget`. While
the binding isn't current, a compact row says so and leaves the symbol out, as it does for any
target; the full row keeps it. This is how Explore answers already.

## Sums by declaration

A rule `instance` may also have `groupBy:"declaration"`, the only accepted value:
`{target:Identity,destination?:Destination,groupBy?:"declaration"}`. An endpoint `instance`
takes none. The advertised schema is unchanged.

- **Which instance.** `groupBy` sums the references of the instance that `target` and
  `destination` name, exactly as without `groupBy`: production and test references in their own
  rows. Without a `destination` it names an instance that has none. When there is no such
  instance, the call fails `not_found`. The [ruling](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8052728976)
  says `invalid_request` for a missing `destination`, but the server can't tell a forgotten one
  from an instance that has none, so the `not_found` message names `destination` instead.
- **Groups.** The section's `rule_instance` and `rule_test_only` rows gain `declarationGroups`,
  with #990's ownership, counts, order, page limit of 20 groups and failures.
- **Paging.** The section's `offset`, `nextOffset` and `total` count groups, as #990's do, and
  not instances. `limit` bounds the evidence sample and, when given, the groups.
- **Compact groups.** With `detail:"full"` a group is #990's. A compact one is
  `{owner,referenceCount,kindCounts}`: `owner` is the declaration's stable lookup key, or its
  syntax ID without one, and is absent for references that no declaration owns. `kindCounts`
  leaves out zeros. `declarationGroups` then has `totalGroups`, `groups` when the page lists
  any, as compact answers leave out every empty list, and `omittedReferences` when it isn't
  zero.

Without `groupBy`, answers are unchanged.
