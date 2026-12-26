# Amendment (#1966): `callers` also lists a function's other uses

- **Issue:** [#1966](https://github.com/SquashMerge/trellis/issues/1966)
- **Owner ruling:** "We should definitely include the extra uses in the caller list" (owner, 2026-12-26). The text below is not approved yet.
- **Date:** 2026-12-26
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [#1690 Explore and the graph](1690-producer-call-rows.md#explore-and-the-graph), [#1852 written once](1852-short-compact-answers.md#written-once), [#1852 rows](1852-short-compact-answers.md#rows), [contract-v1 lookup and reference roles](../../semantic-evidence/contract-v1.md#lookup-and-reference-roles)

`callers` finds calls by name. It misses a function that is passed on, kept in a table,
imported, re-exported or called by another name (`import f as g`, then `g()`). When a type
checker has resolved such a place to exactly this function, `callers` now lists it too.

## Rows

For a function, method or constructor, the list ends with rows of type `use`, after the calls
and the producer rows.

| Field | Meaning |
|---|---|
| `use` | `call`: a call that the calls above leave out, such as one by an import's other name, or one in another language. `import`: the name in an import statement. `reference`: any other place. It doesn't say the function is read there: an assignment to it, a re-export and TypeScript's `typeof f` are references too. |
| `maybeCall: true` | On a `reference` only. The code around the name may call it, but no evidence says that it does: `(f)(1)`, `f.call(x)`, a decorator, a JSX element, or a name inside a Rust macro. |
| `bindingMatch` | `boundHere` when the name can only run this body, as with a plain function. `pointsHere` when another body, such as an override, may run. |
| `callerLookupKey`, `callerRole`, `line`, `inClosure` | As for a call. A use at the top level of a file has `path` and no `callerLookupKey`. |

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
| `total` | all `use` rows of the list, on every page |
| `notFresh` | uses whose evidence isn't `fresh`. They are counted, not listed. Left out at 0. |
| `filesNotChecked` | files searched, in a language that can use the function, that have no type checker evidence for their current text or whose evidence was cut short. Left out at 0. |
| `limits` | always `["unresolvedUses"]`: a use that the type checker couldn't resolve isn't listed. So the list of uses is never said to be complete, even without `filesNotChecked`. |
| `note` | the same in words, in a full answer only |

## What stays the same

- A `use` row is never counted in `boundSites`, `unprovenSites` or the graph, and never closes a
  gap. `completeness` still describes the native calls only, and `functionValues` stays in its
  `limits`. When only `use` rows are left for the next page, the calls' `status` counts as on a last page.
- `paths` and the other source filters apply to the rows and the counts.
- A target with more uses than the reference site bound fails with `bounded_work`.
- Reading a property runs its getter. Such a use is a `reference` without `maybeCall`.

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
name in an `import static`, so such an import isn't listed.

`toolVersion` changes once for the merge batch.
