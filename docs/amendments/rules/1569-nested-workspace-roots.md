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

The checkout's root `Cargo.toml` is a workspace root as before, and its model is built
first, exactly as before. Nothing below changes anything it proves.

A retained nested `Cargo.toml` is a **nested root** when it parses, has a readable
`[workspace]` table and has no `package.workspace` key. Cargo treats a manifest with that
table as a workspace root wherever it is, so the manifest alone proves it. No rules file
is consulted, and a checkout with no top-level manifest can have nested roots. A nested
manifest with no `[workspace]` table is never a root.

A root **claims** its own package, when it has `[package]`, and each retained manifest
below it whose directory, relative to the root's directory, matches its `[workspace]
members` and no `exclude` entry. Only the root's own table is read for this.

## A nested root is proved only when it is disjoint

A nested root is proved when it is disjoint from every other root: the checkout's root and
every other nested root, whether or not that one is itself proved. So two nested roots
that overlap prove nothing, neither of them. The test reads manifests only, in one sorted
pass over the roots. A nested root `N` is disjoint when all of these hold:

1. **Claims.** No manifest `N` claims, its own included, is claimed by another root.
2. **`package.workspace`.** Every manifest `N` claims that has the key names `N`'s
   directory with it, and every retained manifest whose key names `N`'s directory is one
   `N` claims.
3. **Module directories.** A crate's modules live in the directory of its root file. For
   every library root and `src/main.rs` root of a package `N` claims, that directory is
   not the same as, above or below the root-file directory of any such target of a package
   another root claims, nor the checkout's own `src`.
4. **The member bound.** Adding `N`'s members, in manifest-path order, keeps the source
   set within the member bound.

A nested root that fails the test is not proved, and nothing about it is added: no member,
no crate root, no binding, no site, no declaration. Every result is then what it is
without this amendment, with one visible difference. A reference site that has no crate
root, in a file under the directory of a nested root that failed, is unknown with
`rust_nested_workspace_overlap` (conditions 1 to 3) or `rust_nested_workspace_bound`
(condition 4) where it was unknown with `rust_module_ownership_unproved`.

Overlapping layouts are a limit of this rule, not something it decides. Lifting it needs
the rules catalogued in the [design note](../../design/1569-nested-workspace-apps.md#appendix-what-lifting-the-disjointness-limit-would-need).

## Each proved nested root has the #772 model

Everything #772, #1190 and #1265 say of "the root manifest" and its members holds for each
proved nested root and the members it claims: library and binary roots, crate names,
bindings between members of that root, renames and the packages each crate root binds. Two
workspaces may each have a package of one name; the duplicate-name rule applies within one
workspace.

**Inheritance is from the member's own root.** `workspace = true` takes the entry of that
root's `[workspace.dependencies]`, and `edition.workspace = true` that root's
`[workspace.package]`. An inherited `path` is read from that root's directory, wherever
it is read: for a binding between members, for a #1271 site, and for the #1265 package and
conflict rules. The inherited `ManifestEvidence` row names that root's manifest.

The guarantees decided over the whole source set are the existing ones, and none is
strengthened. A file is a crate root only when exactly one proved crate target names it (a
library and a binary of one package that name one file give no root). A module is
resolved only when exactly one crate root reaches it. A file two retained package
manifests name as a target root, members or not, binds no package beyond the `std`, `core`
and `alloc` labels, gives no #1271 site and no #1269 declaration, and has no edition
proof. A directory another retained package discovers targets in, and an absolute target
path, withhold the edition proof only. The checkout's `src/lib.rs` and `src/main.rs` stay
crate roots by convention.

## Other consumers of the member set

- **#1271 structural sites.** Each newly proved member gives one structural `import` site
  per `path` entry, in every declaring table, as any member does. Its destination is read
  from the target directory's own captured manifest, so a site may reach a crate of
  another workspace. That is a reach site only: it binds no name.
- **Names across workspaces.** A `path` dependency whose target is not a member of the
  declaring member's own workspace binds no name, as "a path dependency outside the
  members" binds none. The name is bound but unproved and a path through it is unknown.
- **#1269 declarations.** The members the declaration policy checks are the root's and
  those of every proved nested root, so a nested member's declarations are judged by an
  existing `deny` entry with `declarations = true` and by `declare_only_in`. A
  `declare_only_in` name means every proved member of that package name, in any
  workspace. For a proved nested root, `unprovedManifests` lists what it lists for the
  checkout's root: a manifest the root's `members` match and `exclude` does not name that
  cannot be read, does not parse or is not a proved package. A nested root that is not
  proved adds nothing to the list.
- **Rust HTTP client calls** in a nested member can be resource-rule sites
  ([#1274](../architecture-view/1274-rust-http-clients.md)).

## Proofs withdrawn by this change

None. The checkout root's model is built first and unchanged. A proved nested root adds
members whose manifests no other root claims and crate roots whose module directories no
other root's crates share, so it adds no second claimant, no second target for a root
file, no second root for a module and no binding to a crate the root workspace proves. A
nested root that would do any of these is not proved.

## Bounds and evidence

Roots, claims and members come from the admitted snapshot's retained manifests only. Each
manifest is parsed once, as it is today, within the existing manifest and reference work
bounds. Nothing runs `cargo metadata`. There is no wire change: the `references:v2` and
`rules:v2` shapes, the MCP tools and `toolVersion` are unchanged, and an unknown reason is
a value of an existing field. Whether a nested workspace is an app is
[a separate rule](1569-nested-workspace-apps.md).
