# Amendment (#1614): modules declared inside `cfg_if!` are followed for Cargo targets

- **Issue:** [#1614](https://github.com/SquashMerge/trellis/issues/1614), from the [#1610](https://github.com/SquashMerge/trellis/issues/1610) investigation (cause C1)
- **Owner ruling:** owner, 2026-12-08: "Amend contract v1's conservative `cfg_if!` limit: a `mod name;` declared inside a module-level `cfg_if!` is followed as a module of that file, when Trellis proves Cargo targets." Recorded in [#1614](https://github.com/SquashMerge/trellis/issues/1614)
- **Date:** 2026-12-08
- **Ratification:** Ratified by the owner's ruling of 2026-12-08; the work bounds added in review (8 KiB per branch, 16 branches per invocation and 16 invocations per document, one authenticated document load as its own advance, one bounded reparse per advance with a deterministic tree-sitter allocation budget, and the 16 MiB shared queue cap) were confirmed by the supervisor on 2026-12-10 as applying the existing Decision 0009 and #394 bounds; text cleared by Prime at 15054322
- **Amends:** [Cargo target namespaces](../../semantic-evidence/contract-v1.md#cargo-target-namespaces)

This narrows the known conservative limit in "Cargo target namespaces" ("macros are not
expanded, so a `mod name;` inside a macro invocation (`cfg_if!`) leaves its whole package
without targets") for one macro form. Every other rule of that paragraph stands.

**`cfg_if!` at module level.** A `cfg_if!`, `cfg_if::cfg_if!` or `::cfg_if::cfg_if!` invocation
written where an item goes in the file's module tree (at the file's top level, or in an inline
module of it, and not in a block) is read in the `cfg-if` crate's form:
`if #[cfg(...)] { ... }`, then any number of `else if #[cfg(...)] { ... }`, then an optional
`else { ... }`, where each predicate is one configuration predicate: `name`,
`name = "value"` with `"value"` a `str` literal rustc accepts (its escapes checked),
`all( .. )` or `any( .. )` of a comma list, or `not( .. )` of one. Plain
comments in the invocation are skipped; a doc comment is an attribute token there, so it
fails the form. The
macro's name is trusted; Trellis does not resolve which macro it names.

- **Items.** Each branch body is parsed on its own as Rust source, with the parser and the
  per-file parse-work bound Trellis already uses. It must parse without an error, and each of
  its item lists (the branch, and each inline module in it) must hold items only: `mod`,
  `use`, `extern crate`, `const`, `static`, `type`, `fn`, `struct`, `union`, `enum`, `trait`,
  `impl`, an `extern` block, `macro_rules!`, a braced macro invocation, or a macro invocation
  ended by `;`, with their attributes, and no attribute left without its item. A free
  `const`, `static` or `type` needs its `=`, and an `impl` its body. Doc comments
  count as attributes: `//!` and `/*! */` are inner, `///` and `/** */` outer. Inner
  attributes may only open an inline module's body, before anything else, and never stand in
  a branch itself. A branch that
  isn't such a list is not followed.
- **Every branch.** Each branch's items are items of the module where the invocation stands.
  A `mod name;` in any branch is a module of that file, found by rustc's rules as if it were
  written there. Every branch is followed, because which `cfg` holds isn't proved, as for any
  other `#[cfg]`'d module. A module two branches both declare is the same module.
- **Inline modules.** A `mod name { ... }` in a branch with no `path` attribute, outer or inner,
  is an inline module, and its items are read the same way, with `name` added to the inline
  path.
- **Nested.** A `cfg_if!` written as an item of a branch, or of an inline module in one, is read
  the same way, up to 8 levels of `cfg_if!` deep. Each level parses its branches' bytes once
  more, so the depth bounds the work at a fixed multiple of the document. Adding a document
  only queues its invocations, by their branches' byte ranges; the Cargo target continuation
  reads the document again through the same length- and hash-checked source read and reparses
  one branch per advance. The document is read and authenticated once for all its branches, in an
  advance of its own (one document, the unit a Sources step reads), and held only while they
  are read. A branch's reparse is stopped once tree-sitter's allocator calls pass 6
  per byte plus 4,096 (clean Rust needs about 3 per byte; only error recovery goes past it),
  and the invocation is then not followed. A branch longer than 8 KiB, an invocation with more than 16
  branches (nested invocations' branches included), or a document with more than 16
  module-level invocations, is not followed, so no advance reparses more than 8 KiB and a
  document takes at most 256 branch advances (Decision 0009's slice). The queued branches hold
  byte ranges and one shared inline module path per invocation, and the queue holds at most
  16 MiB across a revision's documents: once it is full, later documents' invocations, in the
  canonical document order every admission path shares, are not followed. An inline module path
  longer than 256 bytes (its names, one separator each) where a `cfg_if!` is read is not
  followed either, which bounds what each module reference copies.
- **Not followed.** An invocation that does not have that exact form; an invocation inside an
  inline module whose outer or inner attributes hold the identifier `path`, comments aside; a
  branch that is not a
  list of items; a `mod` in a branch whose attributes hold the identifier `path` anywhere in
  their tokens, comments and string literals aside (a `#[path]`, or a `cfg_attr` that could
  set one); a `mod name;` in a block, in the arguments of another macro, or in a
  `macro_rules!` body, inside a branch;
  an `include!` anywhere in a branch, in a nested `cfg_if!`, a block or a macro body
  included; and a `cfg_if!` deeper than the bounds above. A nested `cfg_if!` that isn't
  followed leaves the branch that holds it not followed. Each leaves the outermost invocation
  as the limit stated: when it holds a `mod name;`, its whole package has no targets.

Other macros, and `include!` (literal or inside a macro), are unchanged: they stay the limits
the contract and #1165 state. Reading `cfg_if!` adds no input: it reads the same captured
source bytes and their existing parse, with work linear in that parse.
