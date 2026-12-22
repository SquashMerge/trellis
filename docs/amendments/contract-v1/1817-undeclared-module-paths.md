# Amendment (#1817): an undefined name in the checkout's own crates is not external

- **Issue:** [#1817](https://github.com/SquashMerge/trellis/issues/1817)
- **Owner ruling:** the acceptance of [#1817](https://github.com/SquashMerge/trellis/issues/1817): every module path that loads a file reaches its declarations, or a call through a path that can't be bound keeps the answer from being `complete`, while a call that really goes to another package is still external
- **Date:** 2026-12-22
- **Ratification:** Ratified by the supervisor on 2026-12-22 under the owner's amendment-ratification delegation (2026-11-08); it only narrows what may be called external, which #1817's acceptance requires.
- **Amends:** [Cargo target namespaces](../../semantic-evidence/contract-v1.md#cargo-target-namespaces)

A Rust file that several modules load has one module path in rust-analyzer's index, so a use
through another path names a symbol the artifact does not define. A use of a global
rust-analyzer symbol that the artifact neither declares nor describes is therefore not
external when the artifact declares the crate root module of the symbol's package. Such a use
stays `unresolved`, with no target and no candidates. The one exception is an item of a trait
`impl` whose self type the artifact declares in the `impl`'s own module, as a derive writes:
it is external as before. The type is looked up in the use's own Cargo target, in the library
the key names, or in a document without a determined target. A symbol of any other package is
external as before.

Known limit: when one module path names two files that both declare or import a type of the
same name, a trait `impl` written by hand in one can be taken for a derived one in the other,
and a call to it is then external ([#1819](https://github.com/SquashMerge/trellis/issues/1819)).
The same holds for a blanket `impl<T>` in one when the other declares a type named `T`. A trait
`impl` that `include!` brings into its type's own module is external too, but the including
file is already a gap, so the answer is not `complete`.

The package is the key's name and version together, so a dependency that shares a checkout
crate's name at another version is another package. The crate root counts as
declared when the artifact has a definition of it. The self type counts only when its definition
joins a measured declaration, so a type that a macro writes does not.

This does not bind the use: which file the other path names is not resolved here. It also
says nothing about uses written inside a file that several modules load, which rust-analyzer
resolves for one of those modules only ([#1819](https://github.com/SquashMerge/trellis/issues/1819)).

Known limit: until [#1819](https://github.com/SquashMerge/trellis/issues/1819) is settled, a call
written in such a file counts as proof for the one module rust-analyzer resolved it for, so the
incoming calls of a function it reaches from another module can be `complete` without that call.
