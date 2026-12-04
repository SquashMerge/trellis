# Amendment (#1270): Rust path selectors in `trellis_rules_for`

- **Issue:** [#1270](https://github.com/SquashMerge/trellis/issues/1270)
- **Owner ruling:** an optional `path` on Rust package selectors in `[[access_rules]]` (owner ruling 2026-11-20 on the Combine rules-language request; recorded in [#1270](https://github.com/SquashMerge/trellis/issues/1270)); the rules amendment is [#1270: module and item paths in access rules](../rules/1270-path-selectors.md)
- **Date:** 2026-11-20
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-11-20 ruling (item 4 of the Combine rules-language request, recorded in #1270), with the documented `use ::path` (#1513) and NFC limits, as confirmed in review.
- **Amends:** [The tool](1376-rules-for.md#the-tool)

`trellis_rules_for` lists each access rule's `selects` entries as the rules file spells them.
A Rust package selector with a `path` ([#1270](../rules/1270-path-selectors.md)) is listed as
`{language:"rust",package,stdlib,path}`, with `path` its segments, raw identifiers without `r#`. Listing
it as `{language,package,stdlib}` would claim the whole package, so the `Selector` schema gains
that closed variant, after the endpoint one. Segments are listed as written, without NFC
normalization: unlike rustc, Trellis reads a composed and a decomposed spelling of one name
(U+00E9, and `e` followed by U+0301) as different segments.

No other tool, schema or answer changes: the check, explain and diff tools keep the
`rules:v2` shape, and the new unknown reasons are values of the existing free-text
`unresolved` and `reason` fields. The variant's `language` is the constant `"rust"`. With it, the legacy `tools/list` frame is
240,069 bytes and the modern one 240,126, under the 253,952-byte budget
([#1376](1376-rules-for.md)). toolVersion 44 after #1500/#1505: #1505 takes 43. `toolVersion`
is **44** (previously 43, #1505).
