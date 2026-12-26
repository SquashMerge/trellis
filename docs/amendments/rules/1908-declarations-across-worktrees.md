# Amendment (#1908): a declaration rule's instances pair across worktrees

- **Issue:** [#1908](https://github.com/SquashMerge/trellis/issues/1908)
- **Owner ruling:** this text is approved, including its limit: where several declarations share a place, a new deviation can read as `unchanged` when another one there is gone, and an additional one always shows (owner, 2026-12-25; recorded on [#1925](https://github.com/SquashMerge/trellis/pull/1925))
- **Date:** 2026-12-25
- **Ratification:** ratified by the owner
- **Amends:** [#1373's identity](1373-rules-diff.md#identity), [#1459's inputs](1459-base-workspace.md#inputs), [#1459's answer](1459-base-workspace.md#answer)

- Two worktrees (#1459) have no SID in common, because each has its own source set. Between
  them, a declaration-rule instance is identified by its rule, its source `{language,path}` and
  its declaration's *place*: the kind and name of the declaration and of each declaration
  around it. Some have more in their place:
  - a Java method or constructor: its parameter types as written, its number of type
    parameters and whether it is variadic;
  - a Rust `impl` block: its header as written, without layout, comments, and a trailing comma
    before `>` or before the body, so a renamed type parameter or a bound moved to `where`
    makes another place. A block whose header isn't plain counts with its whole text instead,
    so any edit in it makes another place. That is one with a constant in braces, a string, a
    character, a macro call, a `!` right before the body, or brackets that don't pair up, as
    with most comparisons and shifts;
  - a TypeScript function, method or constructor: whether its text ends with `}`, as one with
    a body does. This tells an implementation from its overload signatures, except from one
    whose return type ends with `}`: for a function only when no `;` follows it, for a method
    in any case.

  Nothing else is part of a place: not the position, attributes, decorators, modifiers or
  return type, nor, outside Java, the parameters. A TypeScript namespace counts by the last
  part of its name.
- Two declarations pair when each is the only one at its place in its file, counting every
  declaration that the index records, with or without an instance. The declarations around them
  must be the only ones at theirs too, except `impl` blocks: blocks with the same header at the
  top level or in a module are one place, also when only an attribute such as `#[cfg]` tells
  them apart.
- Otherwise, where a side has several at the place or around it, two at one place pair only
  when their own source text is the same byte for byte, in the order they are written. Rust's
  outer attributes and the decorators of Python and of TypeScript methods aren't in that text.
  So an edited declaration that shares its place, such as a `#[cfg]` variant or a Python
  property's setter, has its standing deviation reported as `new` and `fixed`.
- A renamed declaration, or one whose place changed in another way, is another declaration.
- Some aren't told apart, so a new deviation can be reported as `unchanged` when another one at
  the same place is gone: a declaration that was replaced by another at its place, such as a
  method that moved from a `#[cfg(unix)]` block to a `#[cfg(windows)]` one, declarations at one
  place whose texts were exchanged, such as two `#[cfg]` variants, and which of several
  with the same text deviates. One more deviation at a place is always `new` or `unconfirmed`.
- Every declaration has a place, also one without a lookup key, such as an `impl` block or a
  function in a closure.
- A change's `sid` is the later side's when that side has an instance of the same rule for the
  declaration, and the base's otherwise. The arrays keep #1373's order, with this `sid` as its
  last part.
- The first `limitations` entry of the answer also says how a declaration-rule instance is
  compared, and that `unchanged` can mean another declaration at the same place.
- Between two revisions of one checkout, the identity stays the declaration's SID.
