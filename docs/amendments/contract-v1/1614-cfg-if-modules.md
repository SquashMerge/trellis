# Amendment (#1614): modules declared inside `cfg_if!` are followed for Cargo targets

- **Issue:** [#1614](https://github.com/SquashMerge/trellis/issues/1614), from the [#1610](https://github.com/SquashMerge/trellis/issues/1610) investigation (cause C1)
- **Owner ruling:** owner, 2026-12-08: "Amend contract v1's conservative `cfg_if!` limit: a `mod name;` declared inside a module-level `cfg_if!` is followed as a module of that file, when Trellis proves Cargo targets." Recorded in [#1614](https://github.com/SquashMerge/trellis/issues/1614)
- **Date:** 2026-12-08
- **Ratification:** Ratified by the owner's ruling of 2026-12-08
- **Amends:** [Cargo target namespaces](../../semantic-evidence/contract-v1.md#cargo-target-namespaces)

This narrows the known conservative limit in "Cargo target namespaces" ("macros are not
expanded, so a `mod name;` inside a macro invocation (`cfg_if!`) leaves its whole package
without targets") for one macro form. Every other rule of that paragraph stands.

**`cfg_if!` at module level.** A `cfg_if!`, `cfg_if::cfg_if!` or `::cfg_if::cfg_if!` invocation
written where an item goes in the file's module tree (at the file's top level, or in an inline
module of it, and not in a block) is read in the `cfg-if` crate's form:
`if #[cfg(...)] { ... }`, then any number of `else if #[cfg(...)] { ... }`, then an optional
`else { ... }`. The macro's name is trusted; Trellis does not resolve which macro it names.

- **Items.** Each branch is read item by item: outer attributes, an optional visibility, then
  a `mod`, a macro invocation, or another item (`use`, `const`, `static`, `type`,
  `extern crate`, `fn`, `struct`, `union`, `enum`, `trait`, `impl`, an `extern` block, with
  their qualifiers) up to its `;` or braced body. A branch that isn't a list of such items is
  not followed.
- **Every branch.** Each branch's items are items of the module where the invocation stands.
  A `mod name;` in any branch is a module of that file, found by rustc's rules as if it were
  written there. Every branch is followed, because which `cfg` holds isn't proved, as for any
  other `#[cfg]`'d module. A module two branches both declare is the same module.
- **Inline modules.** A `mod name { ... }` without a `path` attribute in a branch is an inline
  module, and its items are read the same way, with `name` added to the inline path.
- **Nested.** A `cfg_if!` written as an item of a branch, or of an inline module in one, is read
  the same way, at any depth. An inline module path longer than 256 bytes (its names, one
  separator each) where a `cfg_if!` is read is not followed, which keeps the reading linear.
- **Not followed.** An invocation that does not have that exact form, a branch token that
  starts no item, an item with no end, a `mod` with an attribute that names `path` (`#[path]`,
  or a `cfg_attr` that could set one), a `mod` not followed by a name and then `;` or a braced
  body, and a `mod name;` inside any other token group of a branch (a function body, or another
  macro's arguments) all leave the invocation as the limit stated: when it holds a `mod name;`,
  its whole package has no targets.

Other macros, and `include!` (literal or inside a macro), are unchanged: they stay the limits
the contract and #1165 state. Reading `cfg_if!` adds no input: it reads the same captured
source bytes and their existing parse, with work linear in that parse.
