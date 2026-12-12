# Amendment (#1645): full output schemas inline a definition where that is smaller

- **Issue:** [#1645](https://github.com/SquashMerge/trellis/issues/1645)
- **Owner ruling:** make the full catalog smaller by removing schema repetition, without changing any tool's behaviour, inputs, outputs or descriptions ([#1645](https://github.com/SquashMerge/trellis/issues/1645), owner, 2026-12-10)
- **Date:** 2026-12-10
- **Ratification:** Ratified by the supervisor on 2026-12-11 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-10 approval of #1645 (shrink the full catalog with no behaviour change), keeps the 2026-12-09 catalog ruling's bounds, and changes no validation rule. Text cleared by Prime2 at 267fbacd (PR #1650)
- **Amends:** [Catalog compaction (#836)](../../mcp-readonly-pilot-contract.md#amendment-836-catalog-compaction), [One failure schema per tool (#864)](../../mcp-readonly-pilot-contract.md#amendment-864-one-failure-schema-per-tool)

`toolVersion` is **56** (previously 55, #1569), because the catalog text changes. That is the
one change to what a tool returns: describe's `toolVersion` is the constant 56. Otherwise no
tool accepts or returns anything different. Every output schema accepts exactly the instances
it accepted at `toolVersion` 55, and every input schema, description and the default catalog's
envelopes are unchanged.

- **Why.** The opt-in full catalog (`--tools all --full-output-schemas`) is bounded by the
  262,144-byte `CATALOG_BYTES` cap (#989 addendum), and the queued catalog changes need room
  under it. #836 rule 4 already moved every subschema repeated within one schema to `$defs`
  where that saves bytes, so what still repeats is shared across tools, which the
  self-contained rule keeps. What remains within a schema is the reverse case: a definition
  whose name is spelled twice, in `$defs` and in a `$ref`, so that it can be used once.
- **Rule.** Each tool's full output schema is published with each definition inlined wherever
  that makes the schema smaller: the definition's text replaces each bare
  `{"$ref":"#/$defs/<name>"}`, and leaves `$defs`. Every definition referenced once is inlined
  this way, and so is a small one referenced a few times (for example `LineSpan`, which is
  `{"$ref":"#/$defs/Range"}`). Definitions are inlined one at a time, the largest saving first,
  until none saves bytes. A definition stays when a reference to it has sibling keywords or
  when it refers to itself. An emptied `$defs` goes. This is #836 rule 4 in both directions:
  a subschema is a definition exactly where that saves bytes.
  - A bare local reference to a definition validates exactly what the definition validates in
    its place (the schemas have no `$id`, `$anchor` or `$dynamicRef`), so the rule changes
    text only.
  - Input schemas keep their definitions as written: clients convert them for models (#1455).
  - The schemas stay self-contained, with local `$ref`s only and no `$schema` (#836).
- **Names.** The contract's definition names (`Failure`, `Symbol`, `CallItem`, …) name a
  subschema, wherever the published schema writes it. The code keeps each schema as written,
  with every named definition (`catalog::authored()`), and publishes it in this form. In
  particular each tool's one closed `Failure` (#864) is the last branch of its root `oneOf`,
  written in place.
- **Sizes.** Measured with the largest admitted request ID. The full catalog's modern
  `tools/list` frame is 249,888 bytes (legacy 249,831), 8,211 bytes smaller than at
  `toolVersion` 55 (258,099 modern, 258,042 legacy), which leaves 12,256 bytes under the cap.
  Its output schemas are 215,141 bytes in compact JSON, against 223,352: 194 of their 414
  definitions are inlined. The default catalog (45,851 modern, 45,794 legacy), the
  `--tools explore` catalog (2,392 and 2,335) and every default entry are byte-identical, so
  the 65,536-byte default frame and the per-entry budgets are unaffected.
- **Checks.** A test expands every local reference in each published schema and in the schema
  as written, and requires the two expansions to be equal for every tool, both schemas, and
  `trellis_explore`; nothing else in an entry differs. The real-failure sample (#864) validates
  through the SDK against the published schema, the schema as written and the envelope. The
  real-answer tests (#1590), the #864 failure oracle and the SDK catalog tests run against the
  published schemas, and the frame and per-entry budget tests are unchanged.
- **Unchanged:** every tool, input schema, answer, bound, description, envelope and the
  catalog's order.
