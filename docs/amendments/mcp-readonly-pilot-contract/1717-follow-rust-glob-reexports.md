# Amendment (#1717): Explore follows Rust `pub use` glob re-exports

- **Issue:** [#1717](https://github.com/SquashMerge/trellis/issues/1717)
- **Owner ruling:** [#1717](https://github.com/SquashMerge/trellis/issues/1717) approves, on 2026-12-15, following Rust glob re-exports (`pub use a::*;`, `pub(crate)` too) in a module path at lookup time: each glob site records only its source module, a lookup reads the source module on demand within the same 4-hop bound with a typed refusal past it, a named item shadows a glob item, and cardinality stays exact, with `cfg` variants as candidates.
- **Date:** 2026-12-15
- **Ratification:** Ratified by the supervisor on 2026-12-16 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1717 approval (2026-12-15) and keeps `#[path]`/`cfg_attr(path)` aliasing as the owner's #1165 documented limit, as confirmed in Prime's source review of #1720 (issuecomment-7761952706).
- **Amends:** [#1712 Not followed](1712-follow-rust-reexports.md#not-followed)

This supersedes #1712's "a glob `pub use a::*;` … is not followed" for the globs below.
Everything else in #1671, #1679, #1702 and #1712 is unchanged. `toolVersion`, the tool
descriptions and the output shapes do not change.

## Globs

A derived key of a Rust module path (#1671: `<file>::Name`, or `<file>::<inline>::Name`)
that names nothing else can name what a glob re-export brings into that module. "Nothing
else" means no declaration has that key (of any visibility, including a renaming `use`'s
alias declaration), no named re-export binds it (#1712, proved or past its bound), and the
module binds the name by no other named `use`, of any visibility, proved or not. Rust's
rule applies: a named item or import shadows every glob's item of that name. The shadow is
by name, not by namespace, so a glob item in the other namespace than a named item is not
named either.

Only a `pub` or `pub(crate)` glob in a module's own scope is followed. A private glob, one
with restricted visibility (`pub(super)`, `pub(in path)`), one in a block, and a glob of
another crate's module or of an enum are not.

A glob's source module is what the references core's structural Rust resolution proved
for the glob's own site, while it already resolves that site: one module in the importing
crate. It is recorded as that module's file and inline modules, beside #1712's re-export
records and under the same invalidation. Nothing a glob passes on is recorded or computed
when the index is built. A module whose items a macro call or a cut walk leaves open could
bind any name, so its globs are not followed, not even to refuse: a glob there whose own
path passed the chain bound is not followed either.

The lookup follows the module's globs hop by hop. In each source module, the name is
whatever a declaration of that key, or a named `pub` or `pub(crate)` re-export there
(#1712), names. A declaration counts only when it is `pub` or `pub(crate)`, the items a
glob brings in. A private declaration of that name still shadows the source module's own
globs, so the walk stops there. Otherwise the source module's own globs are followed in
turn.

## `cfg` variants

A glob whose only condition is its own outer `#[cfg(..)]`, such as `#[cfg(unix)] pub use
self::unix::*;` beside a Windows twin, is followed too. This is the one place the
structural resolution reads through `cfg`. The glob's path must start with `self`, `super`,
`crate`, or, in a crate proved to be of edition 2018 or later, a name in the glob's own
module. Each of its names is then read only through linked `mod` items, whatever their
`cfg`. No named import of the name may exist in the scope, and no macro call or cut walk
may leave the scope open. Each `mod` the path reaches, one per `cfg` variant, is one
source. A `#[path]` module is not linked, so it is not reached. Nor is a `mod` with a
`#[cfg_attr(..)]` or any other attribute that makes it uncertain, besides its own outer
`#[cfg(..)]`: a `#[cfg_attr(unix, path = "..")]` could give it another file than the
default one it is linked to, and `cfg_attr` is not evaluated. Such a glob is not followed,
so a name it would bring in is `not_found`, never the default file's item. Which file an
enclosing inline module's `#[path]` or `#[cfg_attr(.., path = ..)]` gives a nested `mod`
stays the documented `#[path]` aliasing limit (#1165).

## Cardinality and the bound

What the globs name joins the literal, module-path, associated-item and named re-export
matches before cardinality, as in #1712. One declaration resolves. Several, such as one per
`cfg` variant (consistent with #1711), return candidates only. None is `not_found` with
#1639's suggestions, and there is no lexical fallback.

The walk follows at most 4 glob hops, the references core's chain bound, and each step is
charged to the lookup's work. A key that still names nothing after 4 hops, where another
glob would follow, is past the bound. So is a glob whose source module the resolver could
not prove because its own path reached the bound. If the lookup then has no other target,
it fails `bounded_work` ("Explore Rust re-export chain"), never with a partial answer. If
it has another target, that answer stands, as in #1712.
