# Amendment (#1569): a nested Cargo workspace root is proved from its own manifest

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569), [#1560](https://github.com/SquashMerge/trellis/issues/1560)
- **Owner ruling:** a nested workspace root is proved from its own manifest (owner ruling 2026-12-06, item 1; recorded on [#1569](https://github.com/SquashMerge/trellis/issues/1569))
- **Date:** 2026-12-06
- **Ratification:** proposed, for the owner's review with the [design note](../../design/1569-nested-workspace-apps.md); not built
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means)

The #772 member rule proves crate roots only for the checkout's root package and the
members its root manifest names. A nested package that is its own Cargo workspace is
neither, so every reference in it was unknown with `rust_module_ownership_unproved`, the
paths into `std` and its declared packages included. This amendment extends the rule to
every workspace root. It changes "the members are the retained nested `Cargo.toml`
directories that the captured root `[workspace] members` literal paths and simple globs
match", and it supersedes one bullet of
[#1265](1265-cargo-member-packages.md): "nested packages outside the members" stay unknown
only when they are in no proved workspace.

**Workspace roots.** A workspace root is:

- the checkout's root `Cargo.toml`, as before, with or without a `[workspace]` table;
- each retained nested `Cargo.toml` that has a `[workspace]` table. Cargo treats a
  manifest with that table as a workspace root wherever it is, so the manifest alone proves
  it. No rules file and no other manifest is consulted.

A nested manifest with no `[workspace]` table is not a root, whatever the manifests above
it say. It is proved only as a member, as before.

**Each root has the #772 model.** Everything #772 and #1265 say of "the root manifest" holds
for each workspace root, read from that root's directory:

- its own package, when it has `[package]`, is a member;
- its `[workspace] members` and `exclude` are matched against the directories of the
  retained manifests below it, relative to its directory;
- a member inherits `workspace = true` dependencies from its own root's
  `[workspace.dependencies]`, and `edition.workspace = true` from its own root's
  `[workspace.package]`. The inherited `ManifestEvidence` row names that root's manifest;
- library and binary roots, crate names, bindings between members, renames and the
  packages each crate root binds are as #772, #1190 and #1265 give them.

A retained manifest is a member of the nearest workspace root above it whose patterns
match it. A workspace root is a member of no other workspace. These prove nothing for the
nested manifest, and leave the workspace above it as it was:

- a nested root that the `members` of a root above it also match (Cargo refuses two roots
  in one workspace);
- a nested root whose package has a `package.workspace` key.

**No binding across workspaces.** A `path` dependency whose directory is a package of
another workspace binds no name, exactly as "a path dependency outside the members" binds
none today. A path through that name stays unknown. Its
[#1271](1271-path-reach-sites.md) structural site is unchanged: it is still reported from
the declaring crate root to the dependency's library root. Two workspaces may each have a
package of one name; the duplicate-name rule applies within one workspace.

**What still proves nothing.** These are decided over every retained package manifest of
the source set, as before, whichever workspace it is in: a root file that two packages
name, a file in a directory another package discovers targets in, and a target named by an
absolute path. A nested root manifest that is unreadable or not valid TOML proves nothing
and fails nothing. Implicit path-dependency members, custom target roots and `build.rs`
are as #1265 leaves them.

**Bounds and evidence.** Roots and members come from the admitted snapshot's retained
manifests only. Each manifest is parsed once, within the existing manifest and reference
work bounds, and the member bound applies to the source set. Nothing runs `cargo metadata`.
There is no wire change: the `references:v2` and `rules:v2` shapes, the MCP tools and
`toolVersion` are unchanged.

**Consequences.** A nested workspace's `std` and registry paths become external packages
and leave the first-party population; `[external_policy] deny`, access rules with package
selectors and the #1269 declaration policy now see its crates as they see any member's. Its
Rust HTTP client calls can be resource-rule sites
([#1274](../architecture-view/1274-rust-http-clients.md)). A fixture crate with a
`[workspace]` table is proved too; whether it is an app is
[a separate rule](1569-nested-workspace-apps.md).
