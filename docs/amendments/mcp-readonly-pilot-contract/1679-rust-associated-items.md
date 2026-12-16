# Amendment (#1679): Explore resolves proved Rust associated items

- **Issue:** [#1679](https://github.com/SquashMerge/trellis/issues/1679)
- **Owner ruling:** [#1679](https://github.com/SquashMerge/trellis/issues/1679) selects option A: reuse the Rust producer's impl self-type proof.
- **Date:** 2026-12-13
- **Ratification:** Ratified by the supervisor on 2026-12-15 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1679 option A ruling, resolving a Rust `Type::item` or `Trait::item` path through same-crate inherent impls with a proven binding or trait-declared items, with cfg variants returned as candidates, trait impls not followed and no lexical fallback, as confirmed in the supervisor's source review.
- **Amends:** [#1671 Rust module paths](1671-lookup-text-module-paths.md#rust-module-paths)

In addition to [#1671's module paths](1671-lookup-text-module-paths.md#rust-module-paths),
Explore recognizes one terminal `Type::item` pair. The leading segments, if any,
must reach the type's module through the same proved file and inline modules.
`crate::Type::item` starts at each crate root. A bare `Type::item` is relative to
any proved module; each matching module contributes. A type is a struct, enum,
union, trait or type alias declared directly in that module. Imports and
re-exports do not supply declarations for the type segment.

The crate must have current Rust semantic evidence at the published core's pin.
For a trait, Explore includes the associated items declared directly in its body.
An inherent impl contributes a directly declared associated item only when the
impl is in a proved module of the same crate and the producer's current type-role
anchor at the exact self-type leaf binds the type declaration. As with the Rules
proof, the impl must apply to all instantiations of the type; for this lookup,
each `'_` in an impl header counts as a separate lifetime parameter. Historical,
missing and conflicting self-type bindings prove nothing. Trait impls, enum
variants, function-local types and function-local impls are not reached.

Each exact match joins the existing literal and module-path matches before
cardinality. Multiple impls, including cfg variants with the same stable lookup
key, are separate candidates. A miss, including a `Type::item` lookup on a
syntax-only index, is `not_found` with the existing lookup guidance. The
file-qualified stable key and syntax ID remain directly usable.

Explore opens the relevant Rust documents at the published core's pin, uses the
core's full document inventory when joining semantic bindings, and charges the
snapshot lookup and proof walk to a per-lookup work budget. A work or deadline
failure cannot return partial matches. This amends resolution only; the tool
catalog and `toolVersion` do not change.
