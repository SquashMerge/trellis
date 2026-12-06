# Amendment (#1265): Rust external packages of Cargo workspace members

- **Issue:** [#1265](https://github.com/SquashMerge/trellis/issues/1265)
- **Owner ruling:** F1a, Cargo-accurate tables everywhere: normal and dev tables bind in lib/bin sources and build tables don't, which aligns the root rule with #772; no `build.rs` crate root for now; the underscore table spellings are read by the root and member parsers; members are the #772 set; a conflicting binding gets its own named reason (owner ruling 2026-11-20, item 3, on the Combine rules-language request; recorded on [#1265](https://github.com/SquashMerge/trellis/issues/1265))
- **Date:** 2026-11-20
- **Ratification:** Ratified by the supervisor on 2026-12-01 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-11-20 ruling, item 3 (F1a).
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means), [Semantic bindings (#523)](../../rules.md#semantic-bindings-523)

This supersedes the "first Rust slice" text, from "The first Rust slice applies root
Cargo evidence only" to "would require a separate contract change", and the tokio and
async-trait proof's "root manifest dependency". External package labels no longer come
only from the root manifest.

<a id="which-crates-bind-packages"></a>
*Amended by [#1569: a nested Cargo workspace root is proved from its own manifest](1569-nested-workspace-roots.md): each nested workspace root's proved members bind their own manifests' packages the same way. (Proposed.)*

**Which crates bind packages.** Every crate root the #772 workspace model proves binds
the packages that its own package's captured `Cargo.toml` declares. That covers the root
package, when the root manifest has `[package]`, and each workspace member: each retained
nested manifest that the root `[workspace] members` patterns match and `exclude` doesn't.
A package's crate roots are its library root (`[lib] path`, else `src/lib.rs`) and its
binary root `src/main.rs` when Cargo builds it, each owned by that package alone. A file
binds what its crate root binds when a proved module chain reaches it. A virtual root
has no crate of its own. Nothing else binds a declared package, so these stay unknown as
before:

- implicit path-dependency members and nested packages outside the members;
- custom target roots (`[[bin]]`, `[[example]]`, `[[test]]` and `[[bench]]` paths,
  `src/bin/`);
- `build.rs` (no build-script crate root for now; #1165 has no build-script model);
- ambiguous ownership, including a root file that another retained package manifest,
  member or not, also names as a target root.

A crate root that no proved package owns still gets the `std`, `core` and `alloc` labels.

The root package now goes through the same model, so its library root may be a `[lib]
path` other than `src/lib.rs`. A root package binds nothing when the model doesn't prove
it: when the root's `[workspace]` can't be read, or when another retained package
manifest names the same root file.

**Tables.** `[dependencies]` and `[dev-dependencies]`, each also under
`[target.'<cfg>']`, bind in lib and bin sources. The legacy spelling `[dev_dependencies]`
is read as `[dev-dependencies]`, and #772's member-to-member bindings read it too.
`[build-dependencies]` and `[build_dependencies]` serve `build.rs` only, so they bind
nothing in lib or bin sources. This changes the root rule, which used to bind build
dependencies as well. Target qualifiers and `optional` still don't prove activation.

**Roles are unchanged.** The table a binding comes from doesn't change a site's role.
Test roles still come only from test classification: a dev dependency used under
`#[cfg(test)]` is a test edge, and one used in production code is a production edge.

**Names.** The Cargo key, with `-` read as `_`, is the binding name. `package = "<name>"`
gives the upstream identity. A string value, or a table with a string `version` or `git`
and no `path`, declares a package. Path dependencies are in-repo crates (#772), never
external packages. Anything else is unproved and stays unknown: non-string fields, no
version and no git.

<a id="inheritance"></a>
*Amended by [#1569: a nested Cargo workspace root is proved from its own manifest](1569-nested-workspace-roots.md): an inherited entry is read from the member's own workspace root, and its `path` is joined to that root's directory. (Proposed.)*

**Inheritance.** `key = { workspace = true, ... }` takes the root manifest's
`[workspace.dependencies]` entry of the same key, with that entry's `package`, `version`,
`git` and `path`. A member-side `package` next to `workspace = true` is ignored, as Cargo
ignores it, so `js = { workspace = true, package = "plain" }` binds `js` to the package
its workspace entry names. #772's member-to-member bindings read an inherited path
dependency the same way: before, a member-side `package` took the entry's place.
These prove nothing:

- a missing entry;
- a `workspace` value that is not `true`;
- an entry that says `workspace` itself.

An inherited package carries two `ManifestEvidence` rows:

- the member's declaration: its manifest, section and key, with `versionConstraint: null`;
- the root's entry: `section:"workspace.dependencies"`, with that entry's constraint.

A `[workspace.dependencies]` entry alone binds nothing.

**Conflicts.** One binding name can be bound to two identities across one package's
binding tables: two packages, a package and a path dependency, two path directories, or
two keys that normalize to one name. It is then unknown with reason
`rust_dependency_conflict`, not `rust_export_name_set_unknown`. Identical declarations
merge their evidence. Two proved identities conflict wherever an unproved declaration
sits among them. With only one proved identity, an unproved declaration leaves nothing
to compare, so the name stays unknown with the ordinary reason. A build-table entry never
conflicts.

**Proved attribute macros.** The `#[tokio::main]`, `#[tokio::test]` and `#[async_trait]`
proof needs a dependency of package `tokio` or `async-trait` in the manifest of the
site's own crate. Before, it had to be in the root manifest. Everything else in that
proof is unchanged.

**Evidence and bounds.** Bindings come from the admitted snapshot's captured manifests
only. Each manifest is parsed once by the workspace model, within the existing manifest
and reference work bounds. Nothing runs `cargo metadata`. Malformed manifests stay
unproved, never empty.
