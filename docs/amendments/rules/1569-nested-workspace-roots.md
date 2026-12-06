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
3. **Containment.** No `members` or `exclude` entry of `N` leaves `N`'s directory. For
   every package `N` claims, the library root, read as a normalized checkout-relative
   path, is inside that package's own directory; a `[lib] path` that leaves it through
   `..`, or that is absolute, fails. The binary root is always the package's own
   `src/main.rs`. No link is followed beyond what capture already resolved.
4. **Module directories.** A crate's modules live in the directory of its root file. For
   every library root and `src/main.rs` root of a package `N` claims, that directory is
   not the same as, above or below the root-file directory of any such target of a package
   another root claims, nor the checkout's own `src`.

A nested root that fails the test is not proved, and nothing about it is added: no member,
no crate root, no binding, no site, no declaration. Every result is then what it is
without this amendment, with one visible difference. A reference site that has no crate
root, in a file under the directory of a nested root that failed, is unknown with
`rust_nested_workspace_overlap` where it was unknown with `rust_module_ownership_unproved`.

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

## What this change can and cannot alter

**The invariant.** A proved nested root gives crate ownership only to files under its own
directory, and to none that a crate of another root owns. So:

- no reference that is resolved without this amendment becomes unknown;
- no file outside a proved nested root gains or loses a crate root, a module owner, a
  binding, a package or an edition proof.

Containment gives the first half: every root file is inside its package, every package is
inside `N`, and `mod` reach never leaves a root file's directory. `build.rs` and the
`[[bin]]`, `[[example]]`, `[[test]]` and `[[bench]]` paths are not crate roots (#1265), so
they give no ownership wherever they point; like every retained manifest's targets they
feed the set-wide guards once, whether or not their workspace is proved. A `#[path]`
attribute and an `include!` give #1271 reach sites that may name a file outside `N`, and
never module ownership; the #1165 limit on a file aliased that way is unchanged.

**Proofs withdrawn: none.** The checkout root's model is built first and is not revised,
and a nested root that would add a second claimant, a second target for a root file or a
second root for a module is not proved.

**New evidence can change a rule verdict.** References and client calls that were unknown
are evidence once their crate is proved. Under this amendment alone, a nested root's files
are governed by the root rules file as before, and the rules see the new evidence:

- **Rows whose source is in a proved nested root** are new or change, under every rule
  that judges references, declarations or client calls: `$layers`, `$external`,
  `$declarations`, `$non_production`, access rules of every selector, and `within`.
  Existing destination rules are unchanged; in particular, a new #1271 site may reach a
  file outside the nested root.
- **Rows whose source is outside** change through the two rules that read the whole
  checkout. `[[centralize]]` ([#1273](1273-centralize.md)): a Rust HTTP client call in a
  newly proved member is a resource-rule site (#1274), so it can be a second owner of an
  endpoint, and an outside owner's row goes from conforms to deviates.
  `declare_only_in` (#1269): a name that names only a nested member was a `reference`
  error and is valid. No other row with an outside source changes under this amendment.

This amendment says nothing of what the later ones change; see the
[design note](../../design/1569-nested-workspace-apps.md#rule-verdicts-that-new-evidence-can-change).

## Bounds and evidence

Roots, claims and members come from the admitted snapshot's retained manifests only. Each
manifest is parsed once, as it is today, within the existing manifest and reference work
bounds. The new members, their #1271 sites and their resolution count toward the existing
bounds, the member bound and the snapshot-wide site limit included, so a checkout close
to a bound can end in the existing typed `bounded_work` failure. Nothing runs `cargo metadata`. There is no wire change: the `references:v2` and
`rules:v2` shapes, the MCP tools and `toolVersion` are unchanged, and an unknown reason is
a value of an existing field. Whether a nested workspace is an app is
[a separate rule](1569-nested-workspace-apps.md).
