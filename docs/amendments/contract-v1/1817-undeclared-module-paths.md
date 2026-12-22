# Amendment (#1817): a use in a module the artifact doesn't declare is not external

- **Issue:** [#1817](https://github.com/SquashMerge/trellis/issues/1817)
- **Owner ruling:** the acceptance of [#1817](https://github.com/SquashMerge/trellis/issues/1817): every module path that loads a file reaches its declarations, or a call through a path that can't be bound keeps the answer from being `complete`, while a call that really goes to another package is still external
- **Date:** 2026-12-22
- **Ratification:** Ratified by the supervisor on 2026-12-22 under the owner's amendment-ratification delegation (2026-11-08); it only narrows what may be called external, which #1817's acceptance requires.
- **Amends:** [Cargo target namespaces](../../semantic-evidence/contract-v1.md#cargo-target-namespaces)

A Rust file that several modules load has one module path in rust-analyzer's index, so a use
through another path names a symbol the artifact does not define. A use of a global
rust-analyzer symbol that the artifact neither declares nor describes is therefore not
external when both hold: the artifact declares the crate root module of the symbol's
package, and it does not declare the symbol's innermost named module in the use's own Cargo
target, in the library the key names, or in a document without a determined target. Such a
use stays `unresolved`, with no target and no candidates. A symbol of any other package, and
one whose module is declared (an item a macro or derive wrote), is external as before.

The package is the key's name and version together, so a dependency that shares a checkout
crate's name at another version is another package. A module counts as declared only when one
of its definitions joins a measured declaration, so a module that a macro writes is not.

This does not bind the use: which file the other path names is not resolved here. It also
says nothing about uses written inside a file that several modules load, which rust-analyzer
resolves for one of those modules only ([#1819](https://github.com/SquashMerge/trellis/issues/1819)).

Known limit: until [#1819](https://github.com/SquashMerge/trellis/issues/1819) is settled, a call
written in such a file counts as proof for the one module rust-analyzer resolved it for, so the
incoming calls of a function it reaches from another module can be `complete` without that call.
