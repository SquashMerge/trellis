# Amendment (#1908): a declaration rule's instances pair across worktrees

- **Issue:** [#1908](https://github.com/SquashMerge/trellis/issues/1908)
- **Owner ruling:** none yet; the owner decides on this text
- **Date:** 2026-12-24
- **Ratification:** proposed
- **Amends:** [#1373's identity](1373-rules-diff.md#identity), [#1459's inputs](1459-base-workspace.md#inputs)

- Two worktrees (#1459) have no SID in common, because each has its own source set. Between
  them, a declaration-rule instance is identified by its rule, its source `{language,path}` and
  its declaration's *place*: the kind, name and signature of the declaration and of each
  declaration around it, and for a Rust `impl` block also its text before the body. Layout and
  comments in that text don't count. The position among equal declarations isn't part of it.
- Two declarations pair when each is the only one at its place in its file, counting every
  declaration, with or without an instance. The declarations around them must be the only ones
  at theirs too, except `impl` blocks: blocks with the same header are one place.
- Where a side has several at one place, two pair only when their source text is the same too,
  in the order they are written. Otherwise a standing deviation is reported as `new` and
  `fixed`.
- Two cases aren't told apart: a declaration that was replaced by another one at the same
  place, and which of several with the same text deviates.
- Every declaration has a place, also one without a lookup key, such as an `impl` block or a
  function in a closure.
- A change's `sid` is the later side's when that side has an instance of the same rule for the
  declaration, and the base's otherwise. The arrays keep #1373's order, with this `sid` as its last part.
- Between two revisions of one checkout, the identity stays the declaration's SID.
