# Amendment (#2046): what `callers` says after an edit

- **Issue:** [#2046](https://github.com/SquashMerge/trellis/issues/2046)
- **Owner ruling:** "yes, approve 2046" to this text (owner, 2026-12-29)
- **Date:** 2026-12-29
- **Ratification:** ratified under the owner's ruling above, after both reviewers approved this text
- **Amends:** [#1966 the opening rule](1966-uses-in-callers.md#amendment-1966-callers-also-lists-a-functions-other-uses), [#1966 rows](1966-uses-in-callers.md#rows), [#1966 the header](1966-uses-in-callers.md#the-header), [#1966 what stays the same](1966-uses-in-callers.md#what-stays-the-same), [#1674 the summary](1674-answer-completeness.md#the-summary), [#1946](1946-unproven-bindings.md#amendment-1946-unproven-callers-are-split-by-what-their-bindings-say), [#1972 every page counts the whole list](1972-call-list-status.md#every-page-counts-the-whole-list), [#1852 metadata](1852-short-compact-answers.md#metadata), [#1852 warnings](1852-short-compact-answers.md#warnings-are-codes), [contract-v1 older-basis reads](../../semantic-evidence/contract-v1.md#native-first-publication-and-older-basis-reads-620), [MCP #620 older-basis reads](../../mcp-readonly-pilot-contract.md#amendment-620-native-first-and-labelled-older-basis-semantic-reads)

An edit can put the type checker's evidence out of date until it has run again and Trellis has
imported the result. Until now, `callers` then dropped a function's other uses, and didn't say how
many of its unproven calls had been resolved. Nothing below counts as proof.

**Other uses stay in the list.** `callers` can now show a `use` row from older evidence, if the file
with the use still matches what the type checker read. The row has
`freshness: "possiblyStale"` and `bindingMatch: "pointsHere"`, never `boundHere`. It means that the
type checker resolved this place to this function, or to a different declaration with the same syntax
ID. It doesn't prove that it still would.

- This also holds if the function's own file has changed. If functions of the same name or Rust `impl`
  blocks were added, removed or reordered, or a new function took an old name, a row can belong to
  another function. The same goes for `boundBefore` below. Uses don't follow a function to a new name
  or file.
- If the file with the use no longer matches the evidence, its old uses aren't listed. For a while
  after an edit, uses can also be missing from unchanged files, for example if something they refer to
  is gone, or if a setting or dependency that the type checker used has changed. Searched files whose
  uses are missing for these reasons count in `filesNotChecked`.
- `total` counts all `use` rows, and `notFresh` now says how many of them are `possiblyStale`.
  `meta.defaults` can hold their `freshness`.
- A page that shows such a row has the warning `staleEvidence`, in compact and full answers.
  *Amended by [#2088: uses it can't list after an edit](2088-uses-left-out-after-an-edit.md).*
- The contracts say that older evidence names the index it comes from and stops at a changed file.
  `use` rows are an exception: `possiblyStale` is their only mark, even if the function's file changed.
  The evidence for the file with the use must still be valid, as before.

**`boundBefore`** is a new number in the `completeness` of `callers`. It counts the listed native calls
that the type checker's evidence resolved directly to this function, in files that still match that
evidence, while the evidence is `possiblyStale`. It isn't a count of what an earlier answer proved: it
can be higher or lower. For a JavaScript or TypeScript constructor, a call that may not be a `new`
call, or only names a `constructor` property, doesn't count. The number covers the whole list on every
page, and is left out at 0. These calls are part of `unprovenBindings.stale` and `unprovenSites`, so a list with `boundBefore` is never `complete`.
As before, `complete` is only about native calls at the answer's `basis`. It says nothing about other
uses, or about edits that aren't indexed yet.

**`editsNotIndexed`** is a new warning of `trellis_explore`: the index it read may not reflect the
files on disk. Before it reads the index, Trellis looks whether the first comparison with the disk
after a start, a reported change, or a comparison that has to be repeated is still waiting. That also
works while an import is running. An import or a type checker run alone doesn't cause the warning.

- It names no file, and the change can be in a file that Trellis doesn't index.
- Without it, changes can still be missing: the report of an edit can come late or not at all, and a
  file can change during the request.
- It belongs to the whole answer, even if that has only one section, and has no count. `catchingUp`
  keeps its meaning and also covers other waiting work.

`toolVersion` is **98** (previously 97).
