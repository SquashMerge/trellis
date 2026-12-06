# Amendment (#1271): native path reach sites for Cargo path dependencies, `#[path]` and `include!`

- **Issue:** [#1271](https://github.com/SquashMerge/trellis/issues/1271)
- **Owner ruling:** F4b: build the native part now and defer the data-file part. A Cargo `path` dependency is reported from the member's crate root to the dependency's library-root module, and `#[path]` and `include!` targets that are indexed Rust modules become native reach sites, with no wire change. These sites never feed crate ownership or edition proofs, so the #1165 limit is unchanged. An uncaptured target stays `unknown` with a named reason. `include_str!`/`include_bytes!` data-file destinations are deferred (owner ruling 2026-11-20, item 5, on the Combine rules-language request; recorded on [#1271](https://github.com/SquashMerge/trellis/issues/1271))
- **Date:** 2026-11-20
- **Supervisor ruling:** 2026-12-03, on the builder's questions: a Cargo path dependency's site is structural, one per declaring manifest entry, in the crate-root document, with range `{0,0}`, no lines and the entry's key as its spelling (R1); build-dependency entries are production sites; a path dependency outside the members resolves through its own captured manifest; an `include!` counts only when it is proved to be the standard library's; a `#[path]` inside or on an inline module is `rust_path_base_unproved`; a `#[path]` site takes the role of its whole `mod` item; the four named reasons
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's F4b ruling for #1271 (native part now, data files deferred) and the supervisor's R1 structural Cargo-site ruling, as confirmed in Prime2's source review.
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means)

Three Rust constructs reach a module by its file path rather than by a name: a Cargo `path`
dependency, a `#[path = "..."]` module and an `include!("...")` call. Until now none was a
reference site, so no layer rule saw them. Each is now an `import` site of the view-time
projection whose destination is a native module `Target`. The `references:v2` and `rules:v2`
shapes, the MCP tools and `toolVersion` are unchanged, and so is the native producer version:
the sites are read from captured source and manifests at view time, and no stored native
fact changes.

Because they are ordinary reference sites, they feed `$layers`, `$non_production`
and every access rule directly, as any `import` does: coverage, the
per-app counts, `--path` filters, exceptions, the rules diff and the ratchet all treat them
like any other site.

## The sites

*Amended by [#1569: a nested Cargo workspace root is proved from its own manifest](1569-nested-workspace-roots.md): the proved members of a nested workspace root give sites too, and a site may reach a file of another workspace. (Proposed.)*

**`#[path = "x.rs"] mod x;`** The site is the attribute: its range and spelling are the
attribute's. It has the role of the whole `mod` item, so a `#[cfg(test)]` written before or
after the `#[path]` makes it test, as Decision 0011 makes the item. The path is read from the
directory of the file that holds the item, as rustc reads it for a module that is not inside
an inline module. Only an outer `path` attribute on a `mod` item is a site.

**`include!("x.rs")`** The site is the macro call. It has the role of its enclosing item. The
path is read from the directory of the file that holds the call. Only the standard library's
spellings are sites: `include!`, and `include!` under `std` or `core`, with or without a
leading `::`. The call must be proved to reach the standard library's macro, with the proof
#1210 gives a bare statement macro: no `macro_rules!`, `#[macro_use]` or `decl_macro` in the
checkout, and no named import of `include` in the scopes from the call's up to its module,
could shadow the name. A call that is not proved is `unknown` with `rust_name_unproved`. A
path spelling (`std::include!`, `core::include!`) is always such a call: #1210 proves a path's
first segment from the call's own scope, and an `include!` makes that scope opaque. An
`include!` still makes its scope opaque, as before: its expansion is another file's items.

**A Cargo `path` dependency.** Each entry of a proved workspace member's own manifest that has
a `path`, or that inherits one with `workspace = true` from the root's
`[workspace.dependencies]`, is one site. Every declaring table counts, `[dependencies]`,
`[dev-dependencies]` and `[build-dependencies]` in either spelling and under
`[target.<cfg>]`, as [#1269](1269-dependency-declarations.md) reads them. The site is at the
member's crate root, placed as #1269 places a declaration: its library root, else its other
root, the first whose file is indexed. A member with neither gives no site.

The site is **structural**: the manifest is no document, so it has no source position.

- `range` is `{start:0,end:0}` and `lines` is `null`. This range is not a source position,
  and no source read is offered for it.
- `spelling` is the entry's key exactly as written in its table, nothing more.
- `relationKind` is `import`, `ownerSyntaxId` and `owner` are the crate root's file module,
  there is no `callId` and `caller`, with `callerReason` `syntax_only`, and `mapping` is
  `structural`.
- The role comes from the table: a dev-table entry is `test`, and a normal or build-table
  entry is `production` (#1269's declaration-site rule).

The manifest's path, table and key are not shown: a manifest `Target` kind is deferred to
[#1272](https://github.com/SquashMerge/trellis/issues/1272). An edge and an unknown of these
sites have this same shape. This replaces, for these sites only, the rule that a projected
site is identified by its exact byte range.

## Destinations

A path normalizes from its directory: `.` and empty segments are dropped and `..` steps up.
The destination is the captured Rust document at the normalized path in the site's own
source set, by its file module. For a Cargo dependency, the path names the dependency's
directory, and the destination is its library root: the `[lib] path` of the captured
`Cargo.toml` in that directory, else `src/lib.rs`. This holds for a member and for a crate
outside the members alike.

Anything else is `unknown`, with one of these reasons:

- **`rust_path_uncaptured`:** the path normalizes inside the checkout, but no captured Rust
  document is there. For a Cargo dependency, also when its directory has no captured
  manifest, the manifest does not parse or is no package, or it has `autolib = false` and no
  `[lib]`.
- **`rust_path_outside_checkout`:** the path is absolute, or its `..` segments leave the
  checkout.
- **`rust_path_unnormalized`:** there is no plain string literal to read, or it does not
  normalize: a non-literal argument such as `concat!(env!("OUT_DIR"), ...)`, an escape, a
  backslash, a NUL, an empty path, or a manifest `path` that is not a string.
- **`rust_path_base_unproved`:** the directory a `#[path]` is read from is not proved,
  because the `mod` item is inline, or is inside an inline module or a block.

## Not crate ownership, not edition proofs

These sites are reach sites only. A `#[path]` module is still a custom root: its file is not
owned by the crate that declares it, so the file's own paths stay unknown as before. A Cargo
path dependency binds no name beyond what #772 and #1265 bind. Neither a `#[path]` module nor
an `include!` is read by the edition proof, so the #1165 limit is unchanged: a file that
another crate pulls in from source is still not detected.

## Deferred

`include_str!` and `include_bytes!` of non-source files need a non-native `Destination`,
which is a wire change. They stay as before, tracked on
[#1272](https://github.com/SquashMerge/trellis/issues/1272).
