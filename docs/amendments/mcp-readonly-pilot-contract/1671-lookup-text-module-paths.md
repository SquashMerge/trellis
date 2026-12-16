# Amendment (#1671): lookup guidance in failure text, Rust module paths, caller keys

- **Issue:** [#1671](https://github.com/SquashMerge/trellis/issues/1671)
- **Owner ruling:** [#1671](https://github.com/SquashMerge/trellis/issues/1671) requests lookup candidates in the failure text, Rust module path resolution in Explore with exact literal semantics, and caller rows that carry a key Explore accepts.
- **Date:** 2026-12-13
- **Ratification:** Ratified by the supervisor on 2026-12-13 under the owner's amendment-ratification delegation (2026-11-08); it extends the owner's rulings on #1639 (actionable lookup candidates), #1640 (compact Explore rows) and #1584 (exact literal lookup), as confirmed in Prime2's source review.
- **Amends:** [Hand-reviewed contract checks](../../mcp-readonly-pilot-contract.md#hand-reviewed-contract-checks-not-executed-tests), [#1584 session selection and input](1584-explore.md#session-selection-and-input), [#1640 default compact rows](1640-explore-compact-sections.md#default-compact-rows-and-metadata)

`toolVersion` is **64** (previously 63, #1673), because the Explore description
changes. The default and all tool sets, their entries and their order are unchanged.

## Failure text

A client can surface only the text of a failed call: code mode throws it and drops
`structuredContent`. So a failure's text summary, `<tool> failed: <code>: <message>`
(W7), continues with the lookup guidance its envelope carries:

- `; candidates (kind, target): ` and the longest leading run of `error.candidates`
  that fits, each as its compact JSON object, joined by `, `. When some are left out it
  ends ` (+N more in structuredContent)`. When not even the first fits (a valid
  selector can need more than the room once JSON-escaped), the text instead says
  `; N candidates omitted (see structuredContent)` (`1 candidate` for one). A selector
  is never cut.
- `; alternative (kind, target): ` and `error.alternative` as its compact JSON object,
  whole and only if it fits the text room. An alternative that doesn't fit is left out
  of the text and stays in `structuredContent`. For example, a directory of 246 quotes
  gives a 524-byte alternative, which a 110-byte text leaves out. The candidate
  omission notice above counts candidates only.

The text stays within the 512-byte summary bound: an alternative that fits is reserved
first, and candidates are added only while they fit, whole. No other failure field is copied, and an
empty candidate list adds nothing. This applies to every tool whose failure carries
these fields; at this writing only `trellis_explore` does. `structuredContent` is
unchanged, and the text is still not a result to decode.

*Amended by [#1702: labelled lookup candidates](1702-labelled-lookup-candidates.md#failure-text): candidates carry a `label`, within the same bound, and the classic lookup-key tools' failures now carry candidates too.*

## Rust module paths

A symbol target that is a crate-relative Rust module path also names the stable lookup
keys that path spells. Such a literal has two or more `::`-separated ASCII Rust
identifiers, optionally starting with `crate`; `self`, `super`, `Self`, the keyword
`mod` or a later `crate` make it no module path. The segments after an optional leading `crate` are the
path below the crate root.

The path is mapped through the proved module tree of the owner-published architecture
core: each Rust document that a unique, witnessed `mod` chain reaches from one crate
root ([#1274](https://github.com/SquashMerge/trellis/issues/1274)). Such a chain follows
only `mod` items without a custom path, so a document's module path is its path below
the root's directory, without `.rs` or `/mod.rs`, so a `mod.rs` is only its
directory's module; a root's own module path is empty.
For each such document whose module path is a proper prefix of the segments, the
document path, `::` and the remaining segments form a candidate key. Every crate whose
tree matches contributes; there is no crate precedence.

The remaining segments must also be a path through modules. A candidate key matches
only an exact complete stable key of a declaration whose every enclosing declaration
is a module: the file's own or an inline `mod`. So every intermediate segment names a
proved module, file or inline, and only the final segment names an item, of any kind.
An item inside a function, an impl, a trait, an enum or any other item scope is not
reached by a path: `crate::outer::local` for `fn outer() { fn local() {} }` names
nothing, and where `mod shared { fn item() {} }` and `fn shared() { fn item() {} }`
share the stable key `src/lib.rs::shared::item`, `crate::shared::item` names only the
module's item. Associated items such as `crate::S::method` are not followed either: this
amendment resolves no `Type::item` path, inherent or trait. Such a miss is `not_found`
with #1639's suggestions, never a lexical guess, and the item's file-qualified stable
key (`src/lib.rs::S::method`) or a suggested syntax ID still resolves it. Resolving
them is [#1679](https://github.com/SquashMerge/trellis/issues/1679). The literal stable
key, which is lexical, and the syntax ID still name these declarations directly.

*Proposed amendment [#1679: proved Rust associated items](1679-rust-associated-items.md) adds a terminal `Type::item` after the proved modules, using current Rust semantic evidence.*

The matches join the literal's own exhaustive symbol matches before cardinality:
one target resolves, several return candidates only, and none is `not_found` with
#1639's suggestions. A document no proved chain reaches, a re-export, an `extern` crate
name or a package name as the first segment is not followed. Resolving a module path
needs the core, so an explicit `kind:"symbol"` with a module-path literal captures the
configuration strictly and waits for the core as an unrestricted lookup does.

*Proposed amendment [#1712: Explore follows Rust `pub use` re-exports](1712-follow-rust-reexports.md#re-exports) follows a module's named `pub` and `pub(crate)` re-exports as the final segment, through the references core's bounded chains.*

*Amended by [#1702: labelled lookup candidates](1702-labelled-lookup-candidates.md#re-exported-module-paths): a re-exported path that still returns `not_found` (one that neither #1712 nor #1717 follows) has its suggestion labelled with the defining key; #1712 and #1717 lookup and cardinality are unchanged.*

## Caller lookup keys

In a compact `incoming_call` row, `callerLookupKey` replaces `callerDisplayKey`. It is
the stable lookup key of the caller (the row's `ownerSyntaxId` declaration), or that
syntax ID when the caller has no stable key. Either is an Explore symbol target, as
`Candidate.lookupKey` is. A duplicate stable key resolves to candidates, among them the
caller; its syntax ID always resolves to the caller. Its size is comparable to the
display key's, with no guarantee: the two spell Rust impl containers differently, and
the syntax ID fallback has its own length. Keys are derived as `stableLookupKey` is, under the same input
bounds and typed failures, for the callers in the requested page window only.

*Proposed amendment [#1672: compact rows](1672-slim-compact-rows.md#compact-rows) makes `callerLookupKey` the only caller handle in a compact row, without `ownerSyntaxId`.*

Full-detail rows are unchanged: `detail:"full"` is the opt-in, inherited
`IncomingItem` DTO that [#1640](1640-explore-compact-sections.md#input-and-compatibility)
keeps on the pre-compaction path. Its rows keep `callerDisplayKey` and gain no
`callerLookupKey`.
