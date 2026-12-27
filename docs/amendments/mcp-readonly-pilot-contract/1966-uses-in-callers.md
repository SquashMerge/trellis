# Amendment (#1966): `callers` also lists a function's other uses

- **Issue:** [#1966](https://github.com/SquashMerge/trellis/issues/1966)
- **Owner ruling:** "We should definitely include the extra uses in the caller list" (owner, 2026-12-26). The text below is not approved yet.
- **Date:** 2026-12-26
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [#1690 Explore and the graph](1690-producer-call-rows.md#explore-and-the-graph), [#1852 written once](1852-short-compact-answers.md#written-once), [#1852 rows](1852-short-compact-answers.md#rows), [#1744 callers and callees](1744-explore-parity.md#callers-and-callees), [contract-v1 lookup and reference roles](../../semantic-evidence/contract-v1.md#lookup-and-reference-roles)

`callers` finds calls by name. It misses a function that is passed on, kept in a table,
imported, re-exported or called by another name (`import f as g`, then `g()`). `callers` now
lists such a place too, when all of this holds: the evidence of the selected type checker is
current, Trellis can match it to a place in the source, it resolves to exactly this function,
and the place isn't already in the list.

## Rows

For a function, method or constructor, the list ends with rows of type `use`, after the calls
and the producer rows.

| Field | Meaning |
|---|---|
| `use` | `call`: a call that the calls above leave out, such as one by an import's other name, or one in another language. `import`: the name in an import statement, including a re-export with Rust's `pub use`. `reference`: any other place. It doesn't say the function is read there: an assignment to it, a JavaScript or TypeScript re-export with `export`, and TypeScript's `typeof f` are references too. |
| `maybeCall: true` | On a `reference` only. The function itself may be what the code calls here, but no evidence says that it is: `(f)(1)`, `(g || f)(1)`, `f.call(x)`, a decorator, a JSX element, or a name inside a Rust macro or a syntax error. A type (`(g as typeof f)()`), an argument, or the object of another member (`f.name.trim()`) isn't marked. |
| `bindingMatch` | Both values say that the name means this function. `boundHere`: Trellis knows that the function has one fixed body. `pointsHere`: Trellis doesn't know that, for example because an override could run instead. Neither says that the function runs at this place. |
| Place | A full row has `document`, `range` and `lines`. A compact row has `line`, and `path` unless `callerLookupKey` already names the file. |
| `callerLookupKey`, `callerRole`, `inClosure` | As for a call. A use at the top level of a file has no `callerLookupKey` (null in a full row). |

- **Order:** calls and other references first, imports last. Within each group, production code
  comes before tests, then the order is path and position. It is the same on every page.
- Only evidence that is `fresh` gives rows. No place is listed twice: a call listed above isn't
  repeated, and a producer row gives way to an equal resolved reference, as before (#1684).
- Producer references inside Rust macros keep their `references` rows. They are recovered
  from places Trellis can't parse, so they carry other proof.

## The header

`meta.uses` in a compact answer, and `meta.native.incoming.uses` in a full one:

| Field | Meaning |
|---|---|
| `total` | all `use` rows of the list, on every page. Left out with `notListed`. |
| `notListed` | `"tooMany"` when there are too many uses to list or count. Left out otherwise. |
| `notFresh` | matching uses whose evidence isn't `fresh`. They are counted, not listed. Left out at 0. |
| `filesNotChecked` | files searched, in a language that can use the function, that have no type checker evidence for their current text or whose evidence was cut short. Left out at 0. |
| `limits` | always `["unresolvedUses"]`: a use that the type checker couldn't resolve isn't listed. So the list of uses is never said to be complete, even without `filesNotChecked`. |
| `note` | the same in words, in a full answer only |

## What stays the same

- A `use` row is never counted in `boundSites`, `unprovenSites` or the graph, and never closes a
  gap. `completeness` still describes the native calls only, and `functionValues` stays in its
  `limits`.
- **Last page of the calls:** once a page leaves only `use` rows for later pages, the calls'
  `status` follows the rules for a last page. So it can be `complete` while `page.nextOffset`
  still leads to more uses. This changes #1744's rule that a page with a `nextOffset` is never
  `complete`.
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#every-page-counts-the-whole-list).*
- `paths` applies to the rows and the counts.
- Uses never turn an answer about calls into a `bounded_work` error. If there are more uses in
  the selected files than one answer may read (the reference site bound), every page lists the
  calls and no `use` rows, and the header says `notListed: "tooMany"`. Calls that are already
  listed don't count toward that bound. Narrower `paths` can bring the rows back.
- Reading a property that a type checker resolved to its getter can be listed as a `reference`
  without `maybeCall`. The code there has no call of its own, even though the getter runs.

`meta.defaults` takes `bindingMatch`, `callerRole` and `evidenceTier` for `use` rows, and `path`
is left out as for calls.

## The stored field

A semantic `Reference` gains the optional field `syntax`: `import`, `maybeCall` or `other`. Trellis
reads it from the source while it imports the evidence. It isn't the role `import`, which
only a producer's own mark gives. None of the four pinned producers sets that mark. A reference
without the field counts as `maybeCall`. The index schema is **65**; an older index is rebuilt.

## Checked with real producers

Pyrefly, scip-typescript (TypeScript and JavaScript), rust-analyzer and scip-java, each from its
real output for an invented project to the answer (`tests/fixtures/uses`). scip-java reports no
name in an `import static`, so such an import isn't listed. For `Rates::new` it reports the whole
expression, which Trellis can't match to a name, so that use isn't listed either.

`toolVersion` changes once for the merge batch.
