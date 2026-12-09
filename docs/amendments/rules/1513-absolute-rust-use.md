# Amendment (#1513): absolute Rust use declarations

- **Issue:** [#1513](https://github.com/SquashMerge/trellis/issues/1513)
- **Owner ruling:** read absolute `use` paths through the extern prelude, preserving the edition-2015 guard, as requested in [#1513](https://github.com/SquashMerge/trellis/issues/1513) and confirmed in the [review](https://github.com/SquashMerge/trellis/pull/1563#pullrequestreview-6243204641)
- **Date:** 2026-12-08
- **Ratification:** Ratified by the supervisor on 2026-12-08 under the owner's amendment-ratification delegation (2026-11-08): it extends #1270's ratified extern-prelude reading of leading `::` paths, with its edition-2015 guard, to `use` declarations. Text cleared by Prime2 at e298dd4b (PR #1563)
- **Amends:** [Absolute use declarations in #1270](1270-path-selectors.md#absolute-use-declarations)

This supersedes #1270's sentence that skips `use ::std::fs;` and cuts its scope. A leading
`::` on a Rust `use` declaration is retained through aliases, use lists (including
`use ::{std::fs};`) and globs. In a crate proved to be edition 2018 or later, its first
segment is read only through the extern prelude. A local name cannot take its place.
Proved package paths can match selectors both at the import and at sites reached through
its alias, such as `fs::read` after `use ::std::fs;`.

In edition 2015, `::name` is crate-root-relative. Unless the crate is proved to be edition
2018 or later, the edition-2015 guard applies: the crate root must be read whole and must
not bind the name to anything except the external crate. If `::name` reaches a local
item, the resolver leaves it unknown: it neither emits a local target nor assumes an
external package. An unproved absolute glob does not waive unknown names. Uses through
external globs and re-exports that cannot be resolved to an item path still carry the
named unknown reasons from #1270.
