# Amendment (#1569): a nested Cargo workspace root is proved from its own manifest

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569), [#1560](https://github.com/SquashMerge/trellis/issues/1560)
- **Owner ruling:** a nested workspace root is proved from its own manifest ([rulings of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7458955068), item 1); a nested package with no `[workspace]` table is left out ([answers of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7459462392), item 3)
- **Date:** 2026-12-06
- **Ratification:** proposed, for the owner's review with the [design note](../../design/1569-nested-workspace-apps.md), whose builder decisions 1 to 6 this text follows; not built. It stands alone: it turns on nothing of the [cross-workspace dependency amendment](1569-cross-workspace-dependencies.md)
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means), [Which crates bind packages](1265-cargo-member-packages.md#which-crates-bind-packages), [Inheritance](1265-cargo-member-packages.md#inheritance), [The members checked](1269-dependency-declarations.md#members-checked), [The sites](1271-path-reach-sites.md#the-sites)

The #772 member rule proves crate roots only for the checkout's root package and the
members its root manifest names. A nested package that is its own Cargo workspace is
neither, so every reference the Rust name resolver read in it was unknown with
`rust_module_ownership_unproved`, the paths into `std` and its declared packages
included. This amendment extends the member rule to every workspace root. It binds no name
between two workspaces.

**Changed:** in #772's text, "the members are the retained nested `Cargo.toml` directories
that the captured root `[workspace] members` literal paths and simple globs match" and
"inherits a root `[workspace.dependencies]` `path`"; in #1265, "nested packages outside
the members" and "the root manifest's `[workspace.dependencies]` entry"; in #1269, "Only
the #772 members are checked"; in #1271, the root an inherited `path` is read from.
**Preserved:** everything else of #772, #1190, #1265, #1269 and #1271, including that a
path dependency outside the declaring member's own workspace binds no name.

## Workspace roots

A workspace root is:

- the checkout's root `Cargo.toml`, when the checkout has one, with or without a
  `[workspace]` table, as before;
- each retained nested `Cargo.toml` that parses and has a `[workspace]` table. Cargo
  treats a manifest with that table as a workspace root wherever it is, so the manifest
  alone proves it. No rules file is consulted, and a checkout with no top-level manifest
  can have nested roots.

A nested manifest with no `[workspace]` table is not a root, whatever the manifests above
it say.

## Claims and ownership

A root **claims** its own package, when it has `[package]`, and each retained manifest
below it whose directory, relative to the root's directory, matches its `[workspace]
members` and no `exclude` entry. Only the root's own table is read for this.

A package is a member of a root only when that root is the one root that claims it.
Directory distance never decides.

| Case | Result |
| --- | --- |
| Exactly one root claims the package | It is that root's member and inherits from that root. A root between them that does not claim it, or that excludes it, changes nothing. |
| Two or more roots claim it | No root proves it. Cargo accepts such a checkout from each root and can give the package's files a different inherited edition from each. Every other package of those roots is unaffected. |
| A root's `members` match a nested root's own manifest | That is a package two roots claim: the nested root's own package is unproved, and its other members are unaffected. |
| No root claims it | Unproved, as before. |
| The package has a `package.workspace` key | The key must name, from the package's directory, the directory of its one claimant; otherwise the package is unproved. The key still withholds the edition proof, as before. |
| A retained manifest cannot be read, is not valid TOML, has a `[workspace]`, `members` or `exclude` that cannot be read, or has both `[workspace]` and `package.workspace` | It proves nothing and fails nothing. It could be a root that claims anything below it, so no package in a directory below it is proved by any root. For the checkout's root manifest this is the existing rule. It withdraws one earlier proof: a member below a nested manifest that does not parse. |

## Each root has the #772 model

Everything #772, #1190 and #1265 say of "the root manifest" and its members holds for each
workspace root and the members it owns: library and binary roots, crate names, bindings
between members of that root, renames and the packages each crate root binds. Two
workspaces may each have a package of one name; the duplicate-name rule applies within one
workspace.

**Inheritance is from the member's own root.** `workspace = true` takes the entry of that
root's `[workspace.dependencies]`, and `edition.workspace = true` that root's
`[workspace.package]`. An inherited `path` is read from that root's directory, wherever
it is read: for a binding between members, for a #1271 site, and for the #1265 package and
conflict rules. The inherited `ManifestEvidence` row names that root's manifest.

## What is decided over the whole source set

These guarantees are the existing ones. They now span every workspace of the source set,
and none is strengthened:

- A file is a crate root only when exactly one proved member, of any workspace, names it
  as its library root or its `src/main.rs` root.
- A file that two retained package manifests name as a target root, members or not, binds
  no package beyond the `std`, `core` and `alloc` labels, gives no #1271 site and no
  #1269 declaration, and has no edition proof (#1265, #1165). When one proved member names
  it, it is still that member's crate root for module ownership, as before.
- A file in a directory another retained package discovers targets in, and any retained
  package manifest that names a target by an absolute path, withhold the edition proof
  only, as before.

Implicit path-dependency members, custom target roots and `build.rs` are as #1265 leaves
them.

## Other consumers of the member set

- **#1271 structural sites.** Each newly proved member gives one structural `import` site
  per `path` entry, in every declaring table, as any member does. Its destination is read
  from the target directory's own captured manifest, so a site may reach a crate of
  another workspace. That is a reach site only: it binds no name.
- **Names across workspaces.** A `path` dependency whose target is not a member of the
  declaring member's own workspace binds no name, as "a path dependency outside the
  members" binds none. The name is bound but unproved and a path through it is unknown.
- **#1269 declarations.** The members the declaration policy checks are the proved members
  of every workspace root, so a nested member's declarations are judged by an existing
  `deny` entry with `declarations = true` and by `declare_only_in`. A `declare_only_in`
  name means every proved member of that package name, in any workspace; a name that is
  no proved member is still a `reference` error. `unprovedManifests` also lists a nested
  root manifest that proves nothing and each manifest a nested root claims that proves
  nothing, a twice-claimed one included.
- **Rust HTTP client calls** in a nested member can be resource-rule sites
  ([#1274](../architecture-view/1274-rust-http-clients.md)).

## Bounds and evidence

Roots, claims and members come from the admitted snapshot's retained manifests only. Each
manifest is parsed once, within the existing manifest and reference work bounds, and the
member bound applies to the source set. Nothing runs `cargo metadata`. There is no wire
change: the `references:v2` and `rules:v2` shapes, the MCP tools and `toolVersion` are
unchanged. Whether a nested workspace is an app is
[a separate rule](1569-nested-workspace-apps.md).
