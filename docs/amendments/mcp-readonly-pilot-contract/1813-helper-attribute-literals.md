# Amendment (#1813): helper-attribute strings hold the names they spell

- **Issue:** [#1813](https://github.com/SquashMerge/trellis/issues/1813)
- **Owner ruling:** the owner approved [#1813](https://github.com/SquashMerge/trellis/issues/1813) for 0.3 on 2026-12-21; its acceptance requires a helper attribute's string that spells the queried name to keep the answer from being `complete`
- **Date:** 2026-12-21
- **Ratification:** Ratified by the supervisor on 2026-12-21 under the owner's amendment-ratification delegation (2026-11-08): the bullet it changes was ratified under the same delegation
- **Amends:** [#1738 opaque Rust regions](1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region), [#1788 the rules](1788-inert-macro-literals.md#amendment-1788-literal-inert-local-macros-and-qualified-ecosystem-macros), [#1795 the status](1795-textual-completeness.md#amendment-1795-a-textual-status-for-incoming-calls)

#1738 skipped every literal in an attribute. So `trellis_incoming_calls` could answer
`complete`, with no callers, for a function that serde calls from
`#[serde(deserialize_with = "only_from_serde")]`.

**Helper-attribute literals.** In an opaque Rust region, a string literal inside an attribute
is matched by name for name and reference probes, as written and, unless raw, as decoded. It
holds only the names it spells, never any name. Excepted are the built-in attributes that bind
no name, and `cfg`, `path`, `test` and `derive`. For `cfg_attr`, the predicate is excepted and
each attribute it applies is judged by this rule. For incoming calls such a document's cause is
`literal`. Outgoing-call probes are unchanged. A call no text spells stays under the
`procMacros` limit.

## What follows from it

- **Status.** #1795's rules are unchanged. An incoming-calls answer, and Explore's `callers`,
  is `textual`, with the document in `gapCandidates` (or `partial`, by `bounds`, when its row
  doesn't fit). A caller graph has no `textual`, so it is `partial`. `referenceCoverage`
  counts the document.
- **The `procMacros` limit.** `#[serde(with = "codec")]` calls `codec::serialize` and
  `codec::deserialize`, and no text spells those names there. An answer for either can still be
  `complete`, and `limits` names `procMacros`.
- **Where the attribute is written** doesn't matter: inside a proved list macro's or
  literal-inert macro's tokens, or a `macro_rules!` body, its strings are matched by name too.
  In any other macro's tokens a string still holds any name (#1738). An `include!`d text's
  helper strings count for its includer.

## Built with it

- **The built-in list** is the one `docs/rules.md` gives for attributes that bind no name
  (`allow`, `warn`, `deny`, `forbid`, `expect`, `doc`, `inline`, `repr`, `must_use`, `cold`,
  `no_mangle`, `ignore`, `should_panic`, `track_caller`, `non_exhaustive`, `deprecated`, `link`,
  `recursion_limit`, `no_main`, `global_allocator`, `rustfmt::…` and `clippy::…`), with `cfg`,
  `path`, `test` and `derive`. Any other attribute, an attribute macro such as `tokio::test`
  included, is judged as a helper.
- **`unsafe(attribute)`** is judged as the attribute in it.
- **Bound.** `cfg_attr` is read 8 levels deep. A deeper one is judged whole, as a helper.

`toolVersion` is unchanged: no input, output shape or catalog text changes, only which
documents an answer counts and names, as for #1738, #1788 and #1802. No index format changes:
the probe reads captured source when it answers.
