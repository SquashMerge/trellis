# Amendment (#1569): a declared path dependency binds across Cargo workspaces

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569)
- **Owner ruling:** code references resolve across the boundary when the outer workspace, or any sibling workspace, declares a dependency on the other, and are judged under the rules as a reference between two apps; with no declared dependency there is no code resolution across ([answers of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7459462392), item 1)
- **Date:** 2026-12-06
- **Ratification:** Ratified by the supervisor on 2026-12-07 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1569 answer 1 of 2026-12-06 (a declared dependency binds across workspaces; none declared, nothing resolves across) and the alias-grouping correction posted on #1589. Text reviewed at 21a3c123 (PR #1591). It builds on the [nested workspace roots amendment](1569-nested-workspace-roots.md).
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means)

Under [the roots amendment](1569-nested-workspace-roots.md) a `path` dependency binds a
name only between members of one workspace. This amendment removes that condition. It
changes two phrases of the #772 text: "names another member's library root" and "a path
dependency outside the members prove nothing". Everything else of #772, #1265 and #1271 is
preserved.

## The binding

In a proved member, an otherwise unbound first path segment names the library root of a
proved package of **any** workspace of the source set, when a dependency entry of the
member's own manifest declares it.

- **The entry.** An entry of `[dependencies]` or `[dev-dependencies]`, also under
  `[target.*]`, in the declaring package's own manifest, that has a `path`, or that
  inherits one with `workspace = true` from the **declaring** member's own workspace
  root, read from that root's directory. The target's workspace tables are never read for
  the binding. Build tables bind nothing in lib and bin sources (#1265).
- **The target.** The entry's directory holds a retained manifest that its own workspace's
  model proves as a package, with a library root it owns alone. The entry's `package`, or
  its key when it has none, is that manifest's `package.name`.
- **The name.** A renamed entry (`package = "..."`) binds its key. Any other binds the
  target's crate name: its `[lib] name`, else its package name with `-` as `_`.
- **Not read.** Features, `optional` and target `cfg` on either side: they do not prove
  activation and do not stop the binding, as before.
- **Editions and visibility.** Each crate's paths are read under its own edition proof.
  Local names shadow the crate, and only `pub` items are visible through it.

**An unproved target binds nothing.** When the entry's directory has no retained manifest,
its manifest does not parse or is no package, no proved root claims it, or its
library root is not owned alone, the name is bound but unproved. A path through it is
unknown. It is never read as an external package (#1265: a path dependency is an in-repo
crate), and one name bound to two identities is still `rust_dependency_conflict`.

**New names are chosen together, and an existing name is never taken away.** In each crate, every cross-workspace entry is grouped by the name it would bind (its effective extern name: the key of a renamed entry, else the target's crate name) before any of them is bound.
- If the crate binds that name without these entries (as under the roots amendment, a binary's own library included), that binding stays and the new entries bind nothing. A placeholder created by the same newly admitted entries is not an existing binding.
- If every new entry for the name reaches the same proved library target, they bind it once.
- If they reach two or more distinct proved targets, none of them binds, and a path through the name is unknown with `rust_dependency_conflict`.

The result does not depend on the order of entries, manifests or tables. Cargo fails such a crate with `E0464`; the crate's other paths keep resolving as before. An unproved entry behaves as #1265 says.

**No declared dependency, no resolution.** Nothing else binds a name across a workspace
boundary.

**The #1271 site** for the entry is unchanged, whether or not the name is bound. The
members #1269 checks are unchanged.

## The verdict

A reference resolved this way is an ordinary reference between two files. When the two
are in different apps, the rules judge it as any reference between two apps
([#783 ruling 4](../../rules.md#amendment-783-apps-and-per-app-layers), #1131): `unknown`
with `cross_app` under `$layers`, unless the source's app declares `may_use` of the
destination's app, and judged by any access rule that protects the destination's layer.
The declaration in `Cargo.toml` is not itself a permission.

There is no wire change, and `toolVersion` is unchanged.
