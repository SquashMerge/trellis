# Amendment (#1458): #772 ignores a member-side package beside `workspace = true`

- **Issue:** [#1458](https://github.com/SquashMerge/trellis/issues/1458)
- **Owner ruling:** F1a, "Cargo-accurate everywhere" (owner ruling 2026-11-20, item 3, on the Combine rules-language request; recorded on [#1265](https://github.com/SquashMerge/trellis/issues/1265))
- **Date:** 2026-11-20
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means)

This supersedes the #772 Cargo workspace member rule's text from "or inherits a root
`[workspace.dependencies]` `path` with `workspace = true`" to "a renamed entry
(`package = "..."`) binds its key". That text let a member-side `package` decide a
member-to-member binding even beside `workspace = true`.

**Inherited entries decide.** A member's dependency entry `key = { workspace = true, ... }`
stands for the root manifest's `[workspace.dependencies]` entry of the same key. That
entry's `path`, read from the checkout root, and its `package` decide which member the
key names and whether the entry is renamed. A member-side `package` beside
`workspace = true` is ignored, as Cargo ignores it. So with

```toml
# Cargo.toml
[workspace.dependencies]
foo = { path = "crates/y", package = "y" }

# crates/app/Cargo.toml
[dependencies]
foo = { workspace = true, package = "x" }
```

`foo` binds member `y`'s library, even when a member `x` exists.

**Entries without `workspace = true` are unchanged.** Their own `path`, relative to the
member, and their own `package` decide: a renamed entry binds its key when its `package`
is the package at its `path`, and proves nothing otherwise.

**Unproved forms are unchanged** from #1265: a `workspace` value that is not `true`, a
missing workspace entry and a workspace entry that says `workspace` itself prove
nothing.

**One rule for both resolvers.** #772's member-to-member bindings and #1265's external
packages read a dependency entry through the same resolution, so they can't disagree
about which `package` an inherited entry has. This states, at the #772 rule, the
member-to-member part of the
[#1265 amendment](1265-cargo-member-packages.md)'s "Inheritance" paragraph; it doesn't
change that amendment.
