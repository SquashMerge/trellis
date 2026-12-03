# Amendment (#1273): endpoint destinations in the rules tools

- **Issue:** [#1273](https://github.com/SquashMerge/trellis/issues/1273)
- **Owner ruling:** resource destinations, starting with endpoints, are a `Destination` kind of `rules:v2`, and `toolVersion` is bumped (owner request 2026-11-20); one instance per rule, source file and endpoint, and an `owners` count (owner approval of the #1273 design recommendations, 2026-12-03; recorded on [#1273](https://github.com/SquashMerge/trellis/issues/1273))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1273 rulings (all nine design-note recommendations), with the review-driven scoped-diff guards, access-only endpoint coverage and TRACE handling confirmed by the reviewer.
- **Amends:** [Architecture references and reviewed rules (#129)](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129)

The [rules amendment](../rules/1273-centralize.md) adds `[[centralize]]` and endpoint
destinations. On the wire, in `rules:v2` and without a version bump:

```text
Destination = Target | ExternalIdentity | Endpoint
Endpoint    = {kind:"endpoint", method:string, pathTemplate:string}
RuleEvidence += request?:{method:string|null, pathTemplate:string|null,
                          confidence:"exact"|"template"|"wrapperInferred"|"unresolved"}
RuleInstance += owners?:UInt     // [[centralize]] rows that have an endpoint
```

- **`trellis_rules_check` and `trellis_rules_explain`** gain the `Endpoint` variant,
  `RuleEvidence.request` and `RuleInstance.owners` in their output schemas. A check
  instance's `nextCall` copies an endpoint destination as it copies any other.
- **`trellis_rules_explain`** accepts an endpoint as its input `destination`. It must be
  exactly `{kind:"endpoint",method,pathTemplate}`, with a nonempty method of at most 64 bytes
  and a rooted path template of at most 4,096 bytes; anything else is `invalid_request`.
- **`trellis_rules_diff`** gains the variant in `Destination` (its `nextCall`) and in
  `PortableDestination`: an endpoint is portable as it is.
- `trellis_endpoints`, `trellis_references` and `trellis_show` are unchanged.

The compact catalog grows by 1,638 bytes. The legacy `tools/list` frame is 230,407 bytes and
the modern one 230,464, under the 245,760-byte budget
([#1455](1455-catalog-budget.md)). `toolVersion` is **41** (previously 40,
[#1266](1266-access-rule-destinations.md)).
