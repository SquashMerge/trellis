# Amendment (#1908): a declaration rule's instances pair across worktrees

- **Issue:** [#1908](https://github.com/SquashMerge/trellis/issues/1908)
- **Owner ruling:** none yet; the owner decides on this text
- **Date:** 2026-12-24
- **Ratification:** proposed
- **Amends:** [#1373's identity](1373-rules-diff.md#identity), [#1459's inputs](1459-base-workspace.md#inputs)

- Across two worktrees (#1459), a declaration-rule instance is identified by its rule, its
  source `{language,path}` and its declaration's SID input without the source set: the kind,
  name, signature and ordinal of the declaration and of each declaration around it. Each
  worktree has its own source set, so the SIDs themselves differ.
- Every declaration has this identity, also one without a lookup key, such as a closure.
- It pairs what a SID pairs between two revisions of one checkout, and no more: a renamed
  declaration, or one whose position among equal names changed, is another declaration.
- A change's `sid` is the later side's when that side has an instance of the declaration, and
  the base's otherwise. The arrays stay sorted by it.
- Between two revisions of one checkout, the identity stays the declaration's SID.
