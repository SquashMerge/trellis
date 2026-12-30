# Amendment (#2088): `callers` warns of uses it can't list after an edit

- **Issue:** [#2088](https://github.com/SquashMerge/trellis/issues/2088)
- **Owner ruling:** none yet; this text waits for the owner's approval
- **Date:** 2026-12-30
- **Ratification:** proposed, for the owner's approval
- **Amends:** [#2046](2046-answers-after-an-edit.md#amendment-2046-what-callers-says-after-an-edit), [#1852 warnings](1852-short-compact-answers.md#warnings-are-codes), [#1966 the header](1966-uses-in-callers.md#the-header)

After an edit, `callers` leaves out the uses in a file that no longer matches the type checker's
evidence. If all uses are in such files, the answer could look as if there were none.

`callers` now also has the warning `staleEvidence` if a searched file has no usable type checker
evidence, but the evidence last imported for that file had a use of the target, or of a different
declaration with the same syntax ID. This happens when the file has changed, or something its
evidence depends on.

- **It means** that this use isn't in `use` rows or counts, and that Trellis doesn't know whether it
  is still there. If it was a call, the list can still have it as a native call.
- **It is** on every page, in compact and full answers, and has no count.
- **It goes away** once the file has usable evidence again.
- **Without it, uses can still be missing.** An edit can add a use, a file may never have had
  evidence, and Trellis may not have the earlier evidence.

`filesNotChecked` counts these files as before, and `complete` is still only about native calls.

`toolVersion` stays **99**.
