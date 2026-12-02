# Amendment (#1266): explain takes any instance's destination

- **Issue:** [#1266](https://github.com/SquashMerge/trellis/issues/1266)
- **Owner ruling:** access-rule instances carry their destination on explain, as `$layers` and `$external` do (owner ruling 2026-11-20, item 2; recorded on [#1266](https://github.com/SquashMerge/trellis/issues/1266))
- **Date:** 2026-11-20
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1266 rulings (2026-11-20 items 2 and 7; 2026-12-01 on design revs. 1–2, including Rust inheritance exemptions).
- **Amends:** [Architecture references and reviewed rules (#129)](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129), [Amendment (#769)](../../mcp-readonly-pilot-contract.md#amendment-769-rules-tools-point-to-the-next-call)

`trellis_rules_explain` accepts `destination` with any `rule`; the input schema no longer
restricts it to `$layers` and `$external`. Explain keeps the instances whose rule, target
and destination equal the request's, so a destination sent for a declaration rule (whose
instances have none) is `not_found`, not `invalid_request`. A check instance's `nextCall`
copies its `destination` whenever it is not null. The compact catalog is 110 bytes
smaller, and `toolVersion` is **40** (previously 39, #1455).
