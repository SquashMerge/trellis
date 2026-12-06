# Amendment (#1569): nested Cargo workspace roots are proved, and a declared dependency binds across workspaces

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569), [#1560](https://github.com/SquashMerge/trellis/issues/1560)
- **Owner ruling:** a nested workspace root is proved from its own manifest ([rulings of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7458955068), item 1); code references resolve across the boundary when one workspace declares a dependency on the other, and are judged as a reference between two apps; with no declared dependency nothing resolves across; a nested package with no `[workspace]` table is left out ([answers of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7459462392), items 1 and 3)
- **Date:** 2026-12-06
- **Ratification:** proposed, for the owner's review with the [design note](../../design/1569-nested-workspace-apps.md), whose builder decisions 1 to 3 this text follows; not built
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means)

The #772 member rule proves crate roots only for the checkout's root package and the
members its root manifest names. A nested package that is its own Cargo workspace is
neither, so every reference in it was unknown with `rust_module_ownership_unproved`, the
paths into `std` and its declared packages included. This amendment extends the rule to
every workspace root, and lets a declared `path` dependency bind a crate of another
workspace. It changes three sentences of the #772 text: "the members are the retained
nested `Cargo.toml` directories that the captured root `[workspace] members` literal paths
and simple globs match", "names another member's library root" and "a path dependency
outside the members prove nothing". It supersedes one bullet of
[#1265](1265-cargo-member-packages.md): "nested packages outside the members" stay unknown
only when no workspace proves them.

## Workspace roots

A workspace root is:

- the checkout's root `Cargo.toml`, as before, with or without a `[workspace]` table;
- each retained nested `Cargo.toml` that has a `[workspace]` table. Cargo treats a
  manifest with that table as a workspace root wherever it is, so the manifest alone proves
  it. No rules file and no other manifest is consulted.

A nested manifest with no `[workspace]` table is not a root, whatever the manifests above
it say. It is proved only as a member, as before.

## Each root has the #772 model

Everything #772 and #1265 say of "the root manifest" holds for each workspace root, read
from that root's directory:

- its own package, when it has `[package]`, is a member;
- its `[workspace] members` and `exclude` are matched against the directories of the
  retained manifests below it, relative to its directory;
- a member inherits `workspace = true` dependencies from its own root's
  `[workspace.dependencies]`, and `edition.workspace = true` from its own root's
  `[workspace.package]`. The inherited `ManifestEvidence` row names that root's manifest;
- library and binary roots, crate names, renames and the packages each crate root binds
  are as #772, #1190 and #1265 give them. Two workspaces may each have a package of one
  name; the duplicate-name rule applies within one workspace.

A retained manifest is a member of the nearest workspace root above it whose patterns
match it. A workspace root is a member of no other workspace. These prove nothing for the
nested manifest, and leave the workspace above it as it was:

- a nested root that the `members` of a root above it also match (Cargo refuses two roots
  in one workspace);
- a nested root whose package has a `package.workspace` key.

These are decided over every retained package manifest of the source set, as before,
whichever workspace it is in: a root file that two packages name, a file in a directory
another package discovers targets in, and a target named by an absolute path. A nested
root manifest that is unreadable or not valid TOML proves nothing and fails nothing.
Implicit path-dependency members, custom target roots and `build.rs` are as #1265 leaves
them.

## A declared dependency binds across workspaces

In a proved member, an otherwise unbound first path segment names the library root of a
proved package of **any** workspace of the source set, when a dependency entry of the
member's own manifest declares it. This is #772's binding between members with the
condition that both are in one workspace removed.

- **The entry.** An entry of `[dependencies]` or `[dev-dependencies]`, also under
  `[target.*]`, in the declaring package's own manifest, that has a `path`, or that
  inherits one with `workspace = true` from the **declaring** member's own workspace
  root's `[workspace.dependencies]`. The target's workspace tables are never read for the
  binding. Build tables bind nothing in lib and bin sources (#1265).
- **The target.** The entry's directory holds a retained manifest that its own workspace's
  model proves as a package, a root package or a member, with a library root it owns alone.
  The entry's `package`, or its key when it has none, is that manifest's `package.name`.
- **The name.** A renamed entry (`package = "..."`) binds its key. Any other binds the
  target's crate name: its `[lib] name`, else its package name with `-` as `_`.
- **Not read.** Features, `optional` and target `cfg` on either side: they do not prove
  activation and do not stop the binding, as before.
- **Editions and visibility.** Each crate's paths are read under its own edition proof.
  Local names shadow the crate, and only `pub` items are visible through it.

**An unproved target binds nothing.** When the entry's directory has no retained manifest,
its manifest does not parse or is no package, it is a nested package no workspace proves,
its library root is not owned alone, or its workspace's proof fails, the name is bound but
unproved. A path through it is unknown, as a path through "a path dependency outside the
members" was. It is never read as an external package (#1265: a path dependency is an
in-repo crate), and one name bound to two identities is still `rust_dependency_conflict`.

**No declared dependency, no resolution.** Nothing else binds a name across a workspace
boundary.

**The #1271 site.** Each such entry is still one structural `import` site from the
declaring crate root to the dependency's library root
([#1271](1271-path-reach-sites.md)), whether or not the name is bound.

**The verdict.** A reference resolved this way is an ordinary reference between two files.
When the two are in different apps, the rules judge it as any reference between two apps
([#783 ruling 4](../../rules.md#amendment-783-apps-and-per-app-layers), #1131): `unknown`
with `cross_app` under `$layers`, unless the source's app declares `may_use` of the
destination's app, and judged by any access rule that protects the destination's layer.
The declaration in `Cargo.toml` is not itself a permission.

## Bounds, evidence and consequences

Roots, members and targets come from the admitted snapshot's retained manifests only. Each
manifest is parsed once, within the existing manifest and reference work bounds, and the
member bound applies to the source set. Nothing runs `cargo metadata`. There is no wire
change: the `references:v2` and `rules:v2` shapes, the MCP tools and `toolVersion` are
unchanged.

A nested workspace's `std` and registry paths become external packages and leave the
first-party population. Its Rust HTTP client calls can be resource-rule sites
([#1274](../architecture-view/1274-rust-http-clients.md)). A fixture crate with a
`[workspace]` table is proved too; whether it is an app is
[a separate rule](1569-nested-workspace-apps.md).
