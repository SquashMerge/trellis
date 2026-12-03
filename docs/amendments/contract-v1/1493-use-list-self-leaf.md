# Amendment (#1493): the `self` leaf of a Rust use list is a reference candidate

- **Issue:** [#1493](https://github.com/SquashMerge/trellis/issues/1493)
- **Owner ruling:** emit a native reference for the `self` leaf of a use list, so it joins rust-analyzer's module occurrence and resolves to the module; this is a native extractor output change and bumps the native version (owner, 2026-12-03; the Change section of [#1493](https://github.com/SquashMerge/trellis/issues/1493))
- **Date:** 2026-12-03
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [#279 amendment: native identifier-site candidates](../../semantic-evidence/contract-v1.md#279-amendment-native-identifier-site-candidates)

From native-v21, the Rust row of the admitted identifier-leaf table also admits a `self` node
whose parent is a `use_list`: the `self` of `use a::b::{self, C}`, at any nesting depth
(`use a::{b::{self, C}}`). Its spelling and lookup key are `self`, and it follows the
candidate rules unchanged (ownership, deduplication, ordinals, opaque syntax). rust-analyzer
gives that leaf the occurrence of module `a::b`, which now joins exactly and resolves to the
module's declaration.

No other `self` is a candidate:

- `self as m` in a use list keeps joining through its alias `m`, and `self as _` binds nothing;
- a leading `self::` path segment is not a module import;
- a `self` value, receiver or parameter is not an identifier site.

The candidate still carries no semantic role or target of its own: those come only from an
exact join with authenticated producer proof, as for every other candidate.
