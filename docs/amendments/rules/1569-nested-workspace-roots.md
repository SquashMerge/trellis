# Amendment (#1569): a nested Cargo workspace root is proved from its own manifest

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569), [#1560](https://github.com/SquashMerge/trellis/issues/1560)
- **Owner ruling:** a nested workspace root is proved from its own manifest ([rulings of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7458955068), item 1); a nested package with no `[workspace]` table is left out ([answers of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7459462392), item 3)
- **Date:** 2026-12-06
- **Ratification:** proposed, for the owner's review with the [design note](../../design/1569-nested-workspace-apps.md), whose builder decisions 1 to 6 this text follows and whose owner question 1 asks for the three corrections listed under [Proofs withdrawn by this change](#proofs-withdrawn-by-this-change); not built. It stands alone: it turns on nothing of the [cross-workspace dependency amendment](1569-cross-workspace-dependencies.md)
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
- each retained nested `Cargo.toml` that parses, has a `[workspace]` table and has no
  `package.workspace` key. Cargo treats a manifest with that table as a workspace root
  wherever it is, so the manifest alone proves it. No rules file is consulted, and a
  checkout with no top-level manifest can have nested roots.

A nested manifest with no `[workspace]` table is not a root, whatever the manifests above
it say. A nested manifest with both `[workspace]` and `package.workspace`, which Cargo
rejects, is not a root either: it is a plain package, as it is today.

## Claims and ownership

A root **claims** its own package, when it has `[package]`, and each retained manifest
below it whose directory, relative to the root's directory, matches its `[workspace]
members` and no `exclude` entry. Only the root's own table is read for this. A nested root
whose `[workspace]`, `members` or `exclude` cannot be read proves nothing as a root and
claims nothing.

A package is a member of every root that claims it. Directory distance never decides, and
nothing a root workspace proves today is withdrawn because another manifest lies between a
root and its member.

| Case | Result |
| --- | --- |
| One root claims the package | It is that root's member and inherits from that root. A root between them that does not claim it, or that excludes it, changes nothing. |
| Two or more roots claim it, a nested root's own package that a root above lists included | It is a member of each. Everything read from its own manifest is the same from every root and is proved as for any member: its crate roots, crate names, literal edition, and its own `path` and registry dependencies. What it **inherits** is proved only when every claimant supplies the same value: the same edition string; for a dependency, the same entry, with a `path` that reaches the same directory from each root. Otherwise the edition proof is withheld and the dependency is read as a missing workspace entry. |
| No root claims it | Unproved, as before. |
| The package has a `package.workspace` key | As before: the key withholds the edition proof and changes nothing else. |
| A retained manifest cannot be read or is not valid TOML | It proves nothing, claims nothing and fails nothing. It does not change what a readable root proves of the packages below it. For the checkout's root manifest the existing rule stands. |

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
conflict rules. The inherited `ManifestEvidence` row names that root's manifest. For a
package two roots claim, an agreed inherited entry carries one such row per claimant, in
manifest-path order, and its own `path` dependency binds a member of any of its claimants.

## What is decided over the whole source set

These guarantees are the existing ones, read as the code on main reads them. They now span
every workspace of the source set, and none is strengthened:

- The checkout's `src/lib.rs` and `src/main.rs` are crate roots by convention, with or
  without a manifest, as before. The rules below are for the roots Cargo manifests give.
- A file is a crate root only when exactly one proved **crate target** names it. A target
  is one package's library or its `src/main.rs` binary, so a library and a binary of one
  package that name one file give no root, as before, and so do two targets of two
  workspaces.
- A module is resolved only when exactly one crate root reaches it, as before.
- A file that two retained package manifests name as a target root, members or not, binds
  no package beyond the `std`, `core` and `alloc` labels, gives no #1271 site and no
  #1269 declaration, and has no edition proof (#1265, #1165). When exactly one proved
  target names it, it is still that target's crate root for module ownership, as before.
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
  no proved member is still a `reference` error.
- **`unprovedManifests`.** The rule is by what can be observed, for every root as for the
  checkout's: a retained `Cargo.toml` is listed when some readable root's `members` match
  its directory, `exclude` does not name it, and it cannot be read, does not parse or is
  not a proved package. A nested manifest that parses and has a `[workspace]` table it
  cannot prove anything from is listed too. An unreadable manifest that no root claims is
  not listed, as today. A twice-claimed member with an inherited dependency its claimants
  disagree on is listed, and that entry gives no instance; its other declarations are
  judged as before.
- **Rust HTTP client calls** in a nested member can be resource-rule sites
  ([#1274](../architecture-view/1274-rust-http-clients.md)).

## Proofs withdrawn by this change

The change adds proofs. It withdraws a proof that exists on main only in the three cases
below. In each, Cargo gives the same file a second reading that main's proof contradicts,
so the withdrawal is a correction. Nothing else that is proved on main becomes unproved.

| Case | Proved on main | What Cargo does | Withdrawn |
| --- | --- | --- | --- |
| 1. A package two roots claim inherits a value the roots disagree on. The outer root lists `inner/member`, `inner` lists `member`, and the member has `edition.workspace = true`; or the outer root lists a nested root's own package. | The outer root's value: its edition, or its `[workspace.dependencies]` entry. | `cargo metadata` at the outer root reports edition 2018 for the member and at the inner root 2024, for the same files. For a nested root's own package Cargo rejects the outer workspace ("multiple workspace roots found in the same workspace") and reads the value from the package's own table. | The edition proof, or the inherited dependency's binding, package evidence and #1269 instance. The package stays a proved member, and its manifest is listed in `unprovedManifests` for a dependency. When the roots agree nothing is withdrawn. |
| 2. A newly proved nested package names, as its library or binary root, a file a proved package of another workspace also names (`[lib] path = "../src/shared.rs"`). | The file is the outer package's crate root for module ownership and for names bound to members. Package evidence, #1271 sites and the edition proof are already withheld. | Cargo accepts both manifests and compiles the file as the root of two crates. `pub use dep::X;` in it compiles for the outer package and is `E0432` for the nested one. | The crate root: the paths the name resolver read in that crate are unknown with `rust_module_ownership_unproved`. This is the existing rule for two proved targets of one workspace. |
| 3. A file that a proved crate reaches as an ordinary module is also a newly proved nested package's crate root (`src/inner/mod.rs`, with `src/inner/Cargo.toml` naming it). | The module's names are resolved in the outer crate. | Cargo accepts both manifests. `crate::top()` in the file compiles in the outer crate and is `E0425` in the nested one. | Name resolution in that module and the modules only it reaches. This is the existing rule for a module two crate roots reach. |

**This repository:** none of the three arises, so no number rises. The root `Cargo.toml`
has no `[workspace]` table, so it claims only its own package and no package is claimed
twice. The eight nested manifests with a `[workspace]` table and the ten without name no
target outside their own directory. No file the root crate reaches as a module is under a
nested workspace root. Of the ten, the six that the two fixture workspaces list become
proved and the four that no root claims stay unproved.

## Bounds and evidence

Roots, claims and members come from the admitted snapshot's retained manifests only. Each
manifest is parsed once, within the existing manifest and reference work bounds, and the
member bound applies to the source set, so a checkout with more than 4,096 proved members
across all its workspaces fails `bounded_work`, as one with that many root members does. Nothing runs `cargo metadata`. There is no wire
change: the `references:v2` and `rules:v2` shapes, the MCP tools and `toolVersion` are
unchanged. Whether a nested workspace is an app is
[a separate rule](1569-nested-workspace-apps.md).
