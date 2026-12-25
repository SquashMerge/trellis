# Rust indexing and static sequences

Trellis indexes `.rs` files natively with `tree-sitter-rust` without running `cargo`, `rustc`, `build.rs`, package scripts, or macro expansion. Native indexing provides declarations, call sites, control regions, structural references, and static sequence diagrams; for compiler-resolved call targets, add the pinned `rust-analyzer` producer ([Semantic producers](producers.md)).

## What native Rust extraction measures

- **Declarations:** functions, inherent and trait `impl` methods, `struct`, `enum` (including variants), `union`, `trait` (including associated types), modules, and closures. Signatures without bodies never receive invented behavior.
- **Coordinates and identity:** UTF-8 byte ranges. Call IDs include both start and end byte offsets so chained calls sharing a start position remain distinct.
- **Root config inputs:** `Cargo.toml`, `Cargo.lock`, `rust-toolchain`, and `rust-toolchain.toml` (plus nested `Cargo.toml` files above Rust sources) are hashed as capture inputs.
- **Macro arguments:** native extraction measures calls inside a fixed allowlist of standard, `anyhow`, `tracing`/`log` (format-string-first), and `matches!` (first argument) macros; all other macros stay opaque unless `rust-analyzer`'s resident server adds macro-generated calls. See [Known limitations: Rust macros](known-limitations.md#rust-macros).

## Static sequence behavior and boundaries

Sequence diagrams are built from cached indexed source and measured call sites, never live disk files. See [the Sequence workflow](file-method-sequence.md) for the display and its filters.

- **Represented:** nested receiver and argument evaluation order, branches, `match` guards, loops (`for`, `while`, `loop`), `?` early exit, `.await`, returns, and writes (plain assignment evaluates RHS before assignee).
- **Explicit boundaries (never guessed):** macros (Sequence treats every Rust macro as an `Opaque macro/unsafe/const boundary`, or a hidden logging boundary for recognized logging macros), `unsafe` and `const` blocks, compound assignments, labels/control transfers, `let-else`, array repeats (`[x; n]`), and unsupported expressions.
- **Not executed or inferred:** closure and async bodies do not run at construction time. A closure passed to a call is drawn as a callback block only when it holds a call worth showing; when and how often it runs stays unknown (an async function diagram describes possible execution when polled). Implicit `Drop`, deref/coercion, iterator protocol calls, panics, and divergence paths are not expanded.
- **Bounds:** **200 steps** (2,000 internal work steps), **20 participants**, and **depth 24**, with explicit truncation notices.

## What native extraction does not prove

Without an imported `rust-analyzer` SCIP run, Rust calls remain unresolved syntax evidence: named participant lanes are path/receiver hints, not proven runtime objects or dispatch. Conditional compilation (`#[cfg(...)]`) is not evaluated as compiled truth (though `#[cfg(test)]` marks test roles; see [Decision 0011](semantic-evidence/decisions/0011-test-production-declaration-role.md)).

## See also

- [Known limitations: Rust macros, multi-module files, and nested workspaces](known-limitations.md#rust-macros)
- [Semantic producers: `rust-analyzer`](producers.md)
- [Automatic library catalog (Rust)](automatic-libraries.md)
- [Rust adapter slice contract](rust-slice-contract.md)
