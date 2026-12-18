# Amendment (#1742): crate-relative impl self types in stable lookup keys

- **Issue:** [#1742](https://github.com/SquashMerge/trellis/issues/1742)
- **Owner ruling:** [#1742](https://github.com/SquashMerge/trellis/issues/1742) asks that a method in `impl super::Type` get the canonical `path::Type::method` key, so that spelling resolves and lookup candidates carry it as their label; keys are not a compatibility surface before release.
- **Date:** 2026-12-17
- **Ratification:** Ratified by the owner on 2026-12-18 ("yes to both, go with your recommendations"): lookup keys spell an impl's self type canonically, as its file spells keys, with no alias for the written `super::`/`self::`/`crate::` form. This amends #593's key-spelling rule. Prime's source review cleared it at 74bb3f93 (issuecomment-7836608654).
- **Amends:** [Amendment (#593): stable declaration lookup keys](../../mcp-readonly-pilot-contract.md#amendment-593-stable-declaration-lookup-keys)

`toolVersion` is unchanged: no field, schema, description or catalog entry changes, only
the text of some keys. Keys are derived at read time from cached source and are not
stored, so no index schema changes either.

## Crate-relative self types

A key names a declaration by its document path and the named declarations around it.
#593 kept a Rust implementation's written self-type path verbatim, so a method in
`impl super::Store` in `src/store/display.rs` was keyed
`src/store/display.rs::super::Store::read`, a spelling no other key uses. The written
self-type path now gets its in-file spelling before it becomes the implementation's key
segments:

- Leading `self` segments name the current module and are dropped: `impl self::T` and
  `impl self::inner::T` are keyed as `impl T` and `impl inner::T` are.
- A path that then starts with `super` or `crate` leaves the current module, which no key
  segment can name, so only the type's own name remains: `impl super::Store`,
  `impl super::super::Store` and `impl crate::a::Store` all give `path::Store::read`.
- Every other written path keeps its named segments as #593 says, including a global
  `::` path and a path such as `inner::T` or `std::io::Error`.
- Generic arguments and reference qualifiers are still stripped first. Trait names and
  specializations still do not distinguish keys, and duplicate keys are still
  intentional: `impl a::Store` written as `impl crate::a::Store` beside a local
  `impl Store` share `path::Store::read`, and resolution returns both as candidates.

This is spelling, not type resolution: no module or import is resolved to build a key.
The written `super::`, `self::` and `crate::` spellings are not kept as aliases; they now
miss with `not_found`. That miss gets the ordinary lookup candidates of
[#1639](1639-explore-lookup-failures.md#lookup-failures) and
[#1702](1702-labelled-lookup-candidates.md#candidate-labels), within their existing bounds: no
candidate is added for an old spelling. A candidate that is suggested carries the canonical
key as its `label`, never the written path. A miss can still have no candidates. For example,
the ranked suggestions need a leaf name of at least three characters, so a miss on
`path::super::Store::go` answers `candidates: []`.
