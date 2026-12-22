# Amendment (#1813): helper-attribute strings hold the names they spell

- **Issue:** [#1813](https://github.com/SquashMerge/trellis/issues/1813)
- **Owner ruling:** the owner approved [#1813](https://github.com/SquashMerge/trellis/issues/1813) for 0.3 on 2026-12-21; its acceptance requires a helper attribute's string that spells the queried name to keep the answer from being `complete`
- **Date:** 2026-12-21
- **Ratification:** Ratified by the supervisor on 2026-12-21 under the owner's amendment-ratification delegation (2026-11-08): the bullet it changes was ratified under the same delegation. After Prime2's review of #1815, the supervisor ratified two narrower clauses on 2026-12-22 under the same delegation: the exceptions cover only names no macro can take, and a string is matched by its value
- **Amends:** [#1738 opaque Rust regions](1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region), [#1788 the rules](1788-inert-macro-literals.md#amendment-1788-literal-inert-local-macros-and-qualified-ecosystem-macros), [#1795 the status](1795-textual-completeness.md#amendment-1795-a-textual-status-for-incoming-calls)

#1738 skipped every literal in an attribute. So `trellis_incoming_calls` could answer
`complete`, with no callers, for a function that serde calls from
`#[serde(deserialize_with = "only_from_serde")]`.

**Helper-attribute literals.** In an opaque Rust region, a string literal inside an attribute
is matched by name for name and reference probes, by its value, decoded unless raw. It holds
only the names it spells, never any name. Excepted are the built-in attributes that bind no
name and whose own name no macro can take, and `cfg` and `path`. For `cfg_attr`, the predicate
is excepted and each attribute it applies is judged by this rule. For incoming calls such a
document's cause is `literal`. Outgoing-call probes are unchanged. A call no text spells stays
under the `procMacros` limit.

## What follows from it

- **Status.** #1795's rules are unchanged. An incoming-calls answer, and Explore's `callers`,
  is `textual`, with the document in `gapCandidates` (or `partial`, by `bounds`, when its row
  doesn't fit). A caller graph has no `textual`, so it is `partial`. `referenceCoverage`
  counts the document.
- **The `procMacros` limit.** `#[serde(with = "codec")]` calls `codec::serialize` and
  `codec::deserialize`, and no text spells those names there. An answer for either can still be
  `complete`, and `limits` names `procMacros`.
- **Known limit: a built-in attribute's string that spells the name.** A derive sees every
  attribute on its item, so it can call what `#[doc = "target"]`, `#[must_use = "target"]` or a
  `deprecated` or `expect` note names. These strings stay excepted, so an answer for `target`
  can be `complete` although the text spells it. That is the `procMacros` limit too.
- **Where the attribute is written** doesn't matter: inside a proved list macro's or
  literal-inert macro's tokens, or a `macro_rules!` body, its strings are matched by name too.
  In any other macro's tokens a string still holds any name (#1738). An `include!`d text's
  helper strings count for its includer.

## Built with it

- **The built-in list:** `allow`, `warn`, `deny`, `forbid`, `expect`, `doc`, `inline`, `repr`,
  `must_use`, `cold`, `no_mangle`, `ignore`, `should_panic`, `track_caller`, `non_exhaustive`,
  `deprecated`, `link`, `recursion_limit`, `no_main`, `cfg` and `path`. For each, rustc 1.99.1
  rejects an imported attribute macro, and a derive's registered helper, used under that name
  (E0659, or a reserved name; `cfg_attr` too).
- **Names a program can take:** `test`, `derive`, `global_allocator` and tool paths
  (`rustfmt::…`, `clippy::…`). rustc compiles a program that binds one to its own macro, and
  the macro can call what its string names. Their strings are matched by name, as any other
  attribute's are.
- **By value.** A name matches a whole identifier (XID, compared in NFC, `r#` left out) in the
  string's value. Bytes that aren't UTF-8 only separate identifiers. The value is the one rustc
  1.99.1 gives that kind of literal (`"…"`, `b"…"` or `c"…"`), line continuations included. A
  string rustc rejects is read as written, and a token the scan can't read holds any name
  (#1802). #1674's other-spelling rules and #1738's format placeholders still apply elsewhere,
  not to these strings: `"{name}"` holds `name` and nothing else.
- **`unsafe(…)`** has no rule of its own: a string in `#[unsafe(export_name = "…")]` is
  matched by name.
- **No depth bound.** One forward pass reads the attributes, and a `cfg_attr` nested at any
  depth is read by this rule.
- **The note** says "strings" where it said "macro strings", since a `literal` candidate may
  now be in an attribute.

`toolVersion` is unchanged: no input, output shape or catalog text changes, only which
documents an answer counts and names, and one word of a note, as for #1738, #1788 and
#1802. No index format changes: the probe reads captured source when it answers.
