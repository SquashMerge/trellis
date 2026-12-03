# Amendment (#1493): the `self` leaf of a Rust use list is a reference candidate

- **Issue:** [#1493](https://github.com/SquashMerge/trellis/issues/1493)
- **Owner ruling:** emit a native reference for the `self` leaf of a use list, so it joins rust-analyzer's module occurrence and resolves to the module; this is a native extractor output change and bumps the native version (owner, 2026-12-03; the Change section of [#1493](https://github.com/SquashMerge/trellis/issues/1493))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); a mechanical extension of the ratified #279 identifier-leaf table (the use-list self leaf) and of the #523 semantic-binding anchor rule (path as _ imports).
- **Amends:** [#279 amendment: native identifier-site candidates](../../semantic-evidence/contract-v1.md#279-amendment-native-identifier-site-candidates), [Semantic bindings (#523)](../../rules.md#semantic-bindings-523)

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

## `path as _` imports: bound where the path ends

This part amends [Semantic bindings (#523)](../../rules.md#semantic-bindings-523), whose rule
binds a structural site by the binding that ends where the site ends. A Rust `path as _` import
binds no name, and no producer names its `_`, so no binding ends there. Such a site is bound
instead by the binding that ends where its path ends: the final name of the path, for example
`Write` in `use std::io::Write as _`. The rest of the rule is unchanged: an external binding
resolves the site without a destination unless structural evidence proved a package, a resolved
internal binding maps it to its target's module, and an ambiguous or unresolved binding keeps the
structural result. Any other import, `self as _` included, is still bound only where it ends.
