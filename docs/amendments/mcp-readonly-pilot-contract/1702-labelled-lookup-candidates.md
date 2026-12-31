# Amendment (#1702): labelled lookup candidates, the type-member candidate and classic lookup misses

- **Issue:** [#1702](https://github.com/SquashMerge/trellis/issues/1702)
- **Owner ruling:** [#1702](https://github.com/SquashMerge/trellis/issues/1702) requests a stable-key label next to each lookup candidate's syntax ID within #1671's text bound, a first candidate for a file-qualified key missing only its impl type, no fuzzy resolution, and (in the [owner's comment](https://github.com/SquashMerge/trellis/issues/1702)) the same labelled candidates for every lookup-taking classic tool.
- **Date:** 2026-12-14
- **Ratification:** Ratified by the supervisor on 2026-12-16 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1702 request and comment (labelled candidates within #1671's text bound, the type-member candidate, no fuzzy resolution, and the same candidates on the classic lookup tools), as confirmed in Prime's composition review of #1708 (issuecomment-7777906957).
- **Amends:** [#1639 lookup failures](1639-explore-lookup-failures.md#lookup-failures), [#1671 failure text](1671-lookup-text-module-paths.md#failure-text), [#1671 Rust module paths](1671-lookup-text-module-paths.md#rust-module-paths), [Amendment (#593): stable declaration lookup keys](../../mcp-readonly-pilot-contract.md#amendment-593-stable-declaration-lookup-keys)

`toolVersion` is **69** (previously 68), because lookup failures carry new fields. Tool
descriptions, the default advertised output envelopes, the tool sets, their entries and
their order are unchanged. Resolution is unchanged: no candidate resolves a miss, and no
literal resolves that did not before.

## Candidate labels

A lookup candidate is `{kind, target, label?}`. A `symbol` candidate whose declaration has
a stable lookup key carries it as `label` (`src/store.rs::Store::read`), derived as
`stableLookupKey` is, from the candidate's own document. The label is an Explore target
and a classic `lookupKey` that names, among possibly others, the same declaration as
`target`; `target` stays the syntax ID that names exactly that declaration. A symbol
without a stable key, or whose document's keys are refused for its bounds or encoding,
has no `label`; that refusal never fails the miss. `file`, `layer` and `rule` (#1705)
candidates are already their readable selector and have no `label`.

Labels are derived only for the at most five candidates returned. #1639's ranking, its
bounds and its five-candidate limit are unchanged.

*Amended by [#1744: `trellis_search`, and the `preview` tool set](1744-trellis-search.md): its hits carry the same `label`.*

*Amended by [#2103: an exact name answers with exact matches only](2103-exact-name-answers.md).*

## The type-member candidate

When the literal is an indexed document path, `::` and one further segment with no
`::` (`src/store.rs::open_for_tests`), and exactly one function, method or constructor of
that name sits directly in a type or impl of that document, that member is the first
candidate, with its full key as `label` (`src/store.rs::Store::open_for_tests`). Every
document path the literal starts with is considered; two or more such members, in one
document or across them, give no such candidate. #1639's ranked suggestions follow, without
repeating that member, to at most five in all. The order is deterministic.

This member lookup is exact, by document path and name, so it runs for every admissible
literal, at any length. #1639's similarity ranking keeps its cutoff: a literal over 256
UTF-8 bytes gets no ranked suggestions, so its only possible candidate is this member.

## Failure text

#1671's text summary is unchanged in form and bound: each candidate is still its whole
compact JSON object, now with its `label`, so a labelled candidate is about twice the
bytes and about three fit. The 512-byte bound holds: the longest leading run that fits
is shown and the rest counted (` (+N more in structuredContent)`), or, when not even the
first fits, `; N candidates omitted (see structuredContent)`. A label, like a selector,
is never cut. The text keeps its `candidates (kind, target):` prefix.

## Classic lookup-key misses

A `lookupKey` that matches no declaration in `trellis_declaration`,
`trellis_outgoing_calls`, `trellis_incoming_calls` or `trellis_call_graph` still fails
`not_found`, now with `error.candidates`: the same candidates as above, from the symbol
suggestions only (these tools take only symbols), so every one is a `symbol` candidate
whose `target` is a `symbolId` and whose `label` is a `lookupKey`. The field is present
only when there is a candidate; a miss without one keeps the bare failure. The failure
text carries them as Explore's does. A missing `symbolId` still never infers a key, and
`trellis_find_symbols`' exact-key miss is still its ordinary empty success.
`trellis_references` takes no lookup key. The full output schemas of the four tools add
the closed `error.candidates`; their advertised envelopes are unchanged.

## Re-exported module paths

A module path that names an item only through a `pub use` re-export that neither
[#1712](1712-follow-rust-reexports.md#not-followed) nor
[#1717](1717-follow-rust-glob-reexports.md) follows (for example, one with a package name
as its first segment, `srv::DestinationMutations`, defined in `src/rejoin.rs`) remains a
miss; this amendment does not change which re-exports are followed. It is not `cfg`
gating. Its suggestion, when the leaf name is close enough, is the defining declaration,
now labelled with its key (`src/rejoin.rs::DestinationMutations`), which resolves. A
re-export that #1712 or #1717 follows is handled by their lookup, including their
cardinality and bounded-chain outcomes; this amendment changes neither.
