# Amendment (#2088): `callers` warns of uses it can't list after an edit

- **Issue:** [#2088](https://github.com/SquashMerge/trellis/issues/2088)
- **Owner ruling:** "yes but let's do our best to keep the stale window as short as possible" to this text (owner, 2026-12-30); shortening that window is separate work
- **Date:** 2026-12-30
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [#2046](2046-answers-after-an-edit.md#amendment-2046-what-callers-says-after-an-edit), [#1852 warnings](1852-short-compact-answers.md#warnings-are-codes), [#1966 the header](1966-uses-in-callers.md#the-header)

After an edit, `callers` leaves out the uses in a file that no longer matches the type checker's
evidence. If all uses are in such files, the answer could look as if there were none.

`callers` now also has the warning `staleEvidence` if it leaves out the uses in a searched file
because the type checker's evidence for that file can't be used now, but the file had a use of the
target in the type checker run that the index uses, as it was imported. A use of a different
declaration with the same syntax ID counts too. This happens when the file has changed, or something
its evidence depends on.

- **It means** that this use isn't in `use` rows or counts, and that Trellis doesn't know whether it
  is still there.
- **Native calls that `callers` finds by name don't count** (for a JavaScript or TypeScript
  constructor, `new` calls by its class's name too). Trellis finds them again in the current text,
  so they are still in the list if they are still there.
- **It is** on every page, in compact and full answers, except with `notListed`. It has no count.
- **It goes away** once the evidence for the file can be used again, when the file is renamed or
  deleted, and at the latest with the next imported type checker run. If that run doesn't cover the
  file, its uses are still missing, without this warning.
- **Without it, uses can still be missing.** An edit can add a use, a file may be new or renamed, and
  Trellis may not have the earlier evidence.

`filesNotChecked` counts these files as before. A file that it counts only because its evidence was
cut short or has a gap doesn't cause this warning. `complete` is still only about native calls.

`toolVersion` stays **99**.
