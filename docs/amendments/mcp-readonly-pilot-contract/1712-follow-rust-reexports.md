# Amendment (#1712): Explore follows Rust `pub use` re-exports

- **Issue:** [#1712](https://github.com/SquashMerge/trellis/issues/1712)
- **Owner ruling:** [#1712](https://github.com/SquashMerge/trellis/issues/1712) approves, on 2026-12-15, resolving a Rust module path through `pub use` re-exports with the references core's bounded import and re-export chains, exact cardinality, a typed refusal past the bound and no lexical fallback; `#[path]` modules, `extern crate` and package-name first segments stay out.
- **Date:** 2026-12-15
- **Ratification:** Ratified by the supervisor on 2026-12-15 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1712 ruling (2026-12-15) to follow Rust `pub use` re-exports in Explore module paths, superseding #1671's exclusion for named, same-crate `pub`/`pub(crate)` re-exports resolved by the existing bounded chain walk, with known competing candidates returned and unresolved evidence contributing nothing, as confirmed in the supervisor's and Prime's source reviews.
- **Amends:** [#1671 Rust module paths](1671-lookup-text-module-paths.md#rust-module-paths)

This supersedes #1671's "a re-export … is not followed" for the re-exports below. Where
[#1702's re-exported module paths](https://github.com/SquashMerge/trellis/issues/1702)
says such a path stays a miss, this amendment supersedes that too. Everything else in
#1671, #1679 and #1702 is unchanged. `toolVersion`, the tool descriptions and the output
shapes do not change.

## Re-exports

The final segment of a Rust module path can also name an item through a re-export. When
the segments before it reach a proved module (#1671: a file, or an inline `mod` in one),
and that module has a named `pub` or `pub(crate)` `use` that binds the final segment, the
path names whatever that import binds. This works for `pub use a::B;`, for a renamed
`pub use a::B as C;` (it binds `C`, not `B`), and for each leaf of a `use` list. Only the
name the import binds counts: through `pub use a::B as C`, the path `m::B` names nothing.

A renaming `use a::B as C` is also an `alias` declaration with the key
`<file>::C`, which #1671's module path already named. When the re-export is proved,
its target replaces that alias declaration in the module path's matches. So `m::C`
names `B`'s declaration, not two candidates. The file-qualified key `src/m.rs::C` still
names the alias declaration. When the re-export isn't proved, the alias declaration
stays, as before.

An import's target is what the references core's structural Rust resolution proved for
that import's own site. That resolution follows bounded import and re-export chains: a
named import in the target module, a glob there, `crate::`, `self::` and `super::`
paths, up to 4 hops. Its existing work budget is charged for it. Explore does no
resolution of its own and no lexical guess. A two-hop chain
(`semantic_batch::RetainedStageContinuation` through `retained` to `continuation`)
resolves like a one-hop one.

Each import's resolution is either known or unresolved:

- **Known:** every namespace it binds has only proved declarations and nothing unknown.
  All of those declarations count, even when there are several. For example, one
  `pub use dual::thing;` that reaches both a module and a function named `thing`
  contributes both. These are known competing targets, not unresolved evidence.
- **Unresolved:** anything unknown remains. Such an import contributes no declaration;
  see "The chain bound" and "Not followed" below.

The known declarations join the literal, module-path and associated-item matches before
cardinality:

- One target resolves.
- Several return candidates only. This covers both the single import above and two
  imports of one name in its two namespaces, such as a struct and a function re-exported
  from two modules.
- None is `not_found` with #1639's suggestions.

## The chain bound

If the resolver stops at its 4-hop bound while resolving such an import, and the import
stays unproved, the re-export is past the chain bound. If the lookup then has no other
target, it fails `bounded_work` ("Explore Rust re-export chain"), never with a partial
answer. If it has another target, that answer stands: a re-export that the bound left
unproved never turns a lookup that resolved before this amendment into a failure. Each
import of a key counts on its own. When two imports of one name, in its two namespaces,
are one proved and one past the bound, the proved target is the answer.

## Not followed

These are still not followed, so on their own they are `not_found` with #1639's
suggestions:

- a private `use` (a private renaming `use` still names its own alias declaration, as
  under #1671);
- a `use` with restricted visibility (`pub(super)`, `pub(in path)`) or a `cfg` gate;
- a glob `pub use a::*;`, which re-exports a set of names rather than one;

  *Proposed amendment [#1717: Explore follows Rust `pub use` glob re-exports](1717-follow-rust-glob-reexports.md#globs) follows a module's `pub` and `pub(crate)` globs at lookup time, from each glob's recorded source module.*

- a `use` in a function body or other block, or in an inline module some block holds;
- an unresolved re-export other than one past the chain bound: a macro, a binding or
  glob the resolver can't rule out, or a `#[path]` module on the way. Known competing
  declarations are not in this group: they are candidates, as above;
- a re-export of another crate's item, whether through a package path, an
  `extern crate` or another workspace member;
- a re-export as an intermediate segment (`m::alias::Item` through `pub use inner as
  alias`), and as the type segment of #1679's `Type::item`;
- a package name or an `extern crate` name as the literal's first segment.

A site whose current resolution comes only from a historical semantic projection has no
structural resolution, so its re-export is not followed until that source is current.

On Trellis's own tree, `semantic_batch::RetainedStageContinuation` stays a miss. Its
second hop is `#[path = "retained_continuation.rs"] mod continuation;` in
`src/semantic_batch/retained.rs`. #1702's defining-key label on its suggestion still
names `src/semantic_batch/retained_continuation.rs::RetainedStageContinuation`, which
resolves.
