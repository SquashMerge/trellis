# Amendment (#1856): an answer whose filters leave no file to search isn't complete

- **Issue:** [#1856](https://github.com/SquashMerge/trellis/issues/1856)
- **Owner ruling:** 2026-12-23, owner: fix this in 0.3, so that a references answer over nothing no longer says `complete`
- **Date:** 2026-12-23
- **Ratification:** ratified 2026-12-23 by the supervisor, under the owner's delegation; the [Explore](#explore) part on 2026-12-24 UTC
- **Amends:** [#1688 The summary](1688-reference-completeness.md#the-summary), [#1688 Labels](1688-reference-completeness.md#labels), [#1674 The summary](1674-answer-completeness.md#the-summary), [#1584 Source scope](1584-explore.md#source-scope)

`toolVersion` is **83** (previously 82).

`trellis_references` answered `complete` when `paths`, `prefix` and `app` together selected no
indexed file: "All 0 reference sites in scope are proved". A mistyped directory, or a file
given as `prefix`, read as proof that nothing is referenced.

When a `trellis_references` answer searches no document, in every `groupBy` mode:

- `completeness.status` is `partial`, although `unprovenSites` and `gapDocuments` are 0, and
  so the envelope's `partial` is true;
- `completeness.note` says that no indexed file matches, and names only the filters that were
  given; when `prefix` is one of them, it adds that `prefix` is a directory of source files.
  Without a filter it says that the index has no files;
- `warnings` has the new code `noFileSelected`, with the same message and null provenance,
  before `syntaxOnly`.

A selected file that was searched and has no references is still `complete`.

## Explore

Explore's `paths` select sources after the target resolves, so they can leave a relation no
file to search although the target exists. That relation's `completeness.status` is then
`partial` and its `note` names the relation and says that no indexed file to search for it
matches `paths`. The section's labels are `partial`, with a `noFileSelected` warning of the
same text. The counts are those of an empty relation: a file that wasn't searched adds no gap.

*Amended by [#1852: a compact answer has the code in the relation's `limits` and in its warnings, without the text](1852-short-compact-answers.md#warnings-are-codes).*
*Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#the-reasons).*

| Header | Has no file to search when `paths` select |
| --- | --- |
| `meta.references.out`, also in `structure`, where a workspace target's files are all files | none of the target's files |
| `meta.references.in`, and observed users in `meta.references.users` | no file |
| `meta.native.incoming` (`callers`) | no file in the declaration's language |
| `meta.native.outgoing` (`callees`) | files that leave out the declaration's own |

*Amended by [#2005: calls between JavaScript and TypeScript, and `new` of a class](2005-callers-js-ts.md).*

*Amended by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*

Each relation answers for itself: with `paths` on other files than the target's, `out` has no
file and `in` can still be `complete`. The section's labels combine both, as before, so the
section and the envelope are `partial` even when the `in` that was asked about is `complete`;
the warning names `out`'s relation alone.

The same holds for calls. `paths` chosen for `callers` often leave out the declaration's own
file, so `callees`, if it is asked for too, is `partial`, while `callers` can be `complete`.

Without `paths`, and for a target that has no files, an empty relation is truly empty and
stays `complete`.

*Amended by [#1863: an index without files is `partial`](1863-explore-empty-paths.md#an-index-without-files).*

The other sections claim no completeness, apart from the observed users in `rules`, and are
unchanged. `endpoints` and `metrics` are always `partial`, and so is `rules`, except for a
symbol target. When `paths` leave out the target's file, a symbol's `rules`, `source`, and
`declaration` (except for workspace and endpoint targets) are still empty with
`partial:false` and no warning. That is
[#1863](https://github.com/SquashMerge/trellis/issues/1863).

*Amended by [#1863: those sections are `partial` and warn](1863-explore-empty-paths.md#sections-that-read-the-targets-files).*

## Catalog

The full output schema of `trellis_references` adds the warning code, and its description of
`completeness` says that a file was searched. Its inputs, its description, Explore's entry and
the index are unchanged.
