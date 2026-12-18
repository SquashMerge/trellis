# Amendment (#1741): Rust glob imports are bound where their path ends

- **Issue:** [#1741](https://github.com/SquashMerge/trellis/issues/1741)
- **Owner ruling:** [#1741](https://github.com/SquashMerge/trellis/issues/1741) asks that a Rust glob `use path::*`, also as a leaf of a `use` group such as `use trellis::{model::*}`, target the module its path names, for rules and references, in the shape of #1493's `path as _` rule.
- **Date:** 2026-12-17
- **Ratification:** Ratified by the supervisor on 2026-12-18 under the owner's amendment-ratification delegation (2026-11-08). It extends #1493's `path as _` rule (bind an unnamed import at the end of its own path) to `use_wildcard` sites, with the same shape and no new semantics beyond binding glob imports that rust-analyzer already names at their path. Prime's source review cleared it at 18fa3fce (issuecomment-7836570850).
- **Amends:** [Semantic bindings (#523)](../../rules.md#semantic-bindings-523)

This extends [#1493's `path as _` rule](../contract-v1/1493-use-list-self-leaf.md#path-as-_-imports-bound-where-the-path-ends).
A Rust glob import `path::*` brings in names of the module `path` names but binds no name of
its own, and no producer names its `*`, so no binding ends where the site ends: before this,
such a site was never bound, and with a producer it read `unresolved`. It is now bound by the
binding that ends where its path ends, the module's final name (`model` in `use
trellis::model::*`). This holds at the top of a `use` and for a glob leaf of a use-tree group
alike (`use trellis::{model::*}`, `use crate::{a::b, c::*}`); in a group the path is the leaf's
own, and the site is the leaf.

The rest of the rule is unchanged: a resolved internal binding maps the site to its target's
module, here the glob's module; an external binding resolves the site without a destination
unless structural evidence proved a package; an ambiguous or unresolved binding keeps the
structural result, so a glob whose path no producer resolves stays `unresolved`. A bare `*` leaf
with no path of its own (`use a::{*}`) is still bound only where it ends. The names the glob
brings in stay unenumerated, and the structural resolution of the glob, its bounds and its
recorded reads for incremental builds are unchanged.
