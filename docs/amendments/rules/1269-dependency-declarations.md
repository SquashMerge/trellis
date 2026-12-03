# Amendment (#1269): the Rust dependency-declaration policy

- **Issue:** [#1269](https://github.com/SquashMerge/trellis/issues/1269)
- **Owner ruling:** F1b, option A: `declarations = true` on a `deny` entry adds declaration checking, and `declare_only_in` is a third access-rule mode, with member package names. The instance target is the declaring member's proved crate-root module (lib, else bin), the destination is the externalPackage, the evidence is `[]` and the manifest location comes via the package's ManifestEvidence, with no wire change. Folded in: a root `[workspace.dependencies]` entry alone isn't a declaration; excluded and non-member packages aren't checked; `declarations` is rejected on layer `external` selectors and with `stdlib = true`; a dev-table declaration has the test role, as a declaration-site rule; inherited, renamed and target-table forms are covered. package.json declarations are deferred (owner ruling 2026-11-20, item 4, on the Combine rules-language request; recorded on [#1269](https://github.com/SquashMerge/trellis/issues/1269))
- **Date:** 2026-11-20
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [External package policy](../../rules.md#external-package-policy), [Check and explain data](../../rules.md#check-and-explain-data), [Access rules](1266-access-rules.md#amendment-1266-access-rules), [Ratchet](1266-access-rules.md#ratchet), [Identity](1373-rules-diff.md#identity), [Classification](1373-rules-diff.md#classification)

`$external` needs an observed reference, so a package a member declares and never imports
passed every check. This amendment makes a Cargo dependency declaration a rule instance of
its own, for Rust only.

```toml
[external_policy]
deny = [
  { language = "rust", package = "axum", stdlib = false, declarations = true },
]

[[access_rules]]
id = "js-engine-only-in-daemon"
select = [{ language = "rust", package = "rquickjs", stdlib = false }]
declare_only_in = ["combined"]
```

**`declarations = true`.** A `deny` entry may add `declarations`, a boolean. `true` adds
declaration checking to the ordinary ban: each observed edge to the package is still a
`$external` instance, and each declaration of the package by a workspace member is also a
`deviates` instance of the reserved rule **`$declarations`**. `false`, or no key, is the
plain ban. The key is accepted only on a `deny` entry for a Rust package with
`stdlib = false`. On a layer's `external` selector, beside `stdlib = true` or on another
language it is a located `invalid_rules` `selector` error, whatever its value. `$declarations`
is reserved with every `$` rule ID ([#1263](1263-reserve-dollar-prefix.md)), as `$external`
is.

**`declare_only_in`.** It is a third access-rule mode, beside `allow_only_from` and
`forbid_from` ([#1266](1266-access-rules.md)). Its value is a nonempty list of **member
package names**, at most 1,024; repeats deduplicate. Each declaration of a selected package
by a member is one instance of the rule. The instance `conforms` when the member is listed and
`deviates` otherwise. The rule judges declarations only, never a reference edge.

Every violation is a located `invalid_rules` error:

- **`schema`:** `declare_only_in` beside another mode or `within`, or an empty list.
- **`too_large`:** a list over 1,024 entries.
- **`selector`:** a `select` entry that is not a Rust package selector with
  `stdlib = false`, located at `declare_only_in`.
- **`reference`:** a name that is not the package name of a proved workspace member of the
  evaluated snapshot. A member counts with or without a crate root. The error is located at
  the name, and like an app name ([#794](../../rules.md#amendment-794-authored-apps)) it is
  checked when the file is evaluated against a snapshot.

**What a declaration is.** A declaration is one entry in a member's own captured `Cargo.toml`
that the [#1265](1265-cargo-member-packages.md) parser proves to be a registry or git package.
The entry can be in any of these tables, each also under `[target.'<cfg>']`:

- `[dependencies]`;
- `[dev-dependencies]` or `[dev_dependencies]`;
- `[build-dependencies]` or `[build_dependencies]`.

The entry's package is the one #1265 binds:

- a string, or a table with a string `version` or `git` and no `path`;
- a renamed entry (`web = { package = "axum", ... }`) declares its upstream package;
- an inherited entry (`workspace = true`) declares what the root's
  `[workspace.dependencies]` entry of the same key names, a member-side `package` ignored.

A build table declares, even though it binds nothing in lib or bin sources.

These declare nothing, as #1265 proves nothing from them:

- a path dependency, which is an in-repo crate;
- an entry with non-string fields, or with neither `version` nor `git`;
- a missing workspace entry, or a `workspace` value other than `true`.

A root `[workspace.dependencies]` entry alone is not a declaration: only a member's
`workspace = true` entry declares it. Only the #772 members are checked, the root package
when it has `[package]` and the matched members that `exclude` does not name. An excluded
package and any other nested package are not checked.

**Representation, with no wire change.** One instance per rule, member, package and role:

- `target`: the member's proved crate-root module, its library root, else its binary root
  `src/main.rs`. Only a root the member owns alone, as #1265 proves it, whose file is indexed,
  counts. A member with neither gives no instance.
- `destination`: the package's `externalPackage` identity.
- `evidence` is `[]`, `referenceCount` is 0, `constraints` is `[]`, and there is no
  `kindCounts`.
- `sourceLayer` is the crate root's layer, and `destinationLayer` is the layer whose
  `external` selects the package. Either may be null.

The manifest's path, section, key and version constraint travel in the package's descriptor
in `externalPackages`, one `ManifestEvidence` row per declaration ([Public JSON
payloads](../../rules.md#public-json-payloads)). An inherited declaration has two, as #1265
gives it. They are added to the rows the references already have. Check and explain
describe every instance's destination, so a package that is declared but never used is
described too. Two declarations of one package by one member in one role are one instance,
with both rows: for example, a package in two tables, or under a plain and a renamed key.

**Role.** The role is a declaration-site rule: a declaration in a dev table has the test role.
Its instance is in `testOnly`, with `unresolved:["test_only"]`, and never fails the check.
Declarations in the normal and build tables, and in their target forms, are production. A
member that declares a package in both a dev table and another table has one production and
one test-only instance.

**Filters and apps.** A source filter (`--path`, MCP `paths`) selects declaration instances by
their crate root's path, as it selects any instance by its source. Per-app counts place them
by the crate root.

**Exceptions.** A declaration instance takes no exception:

- `$declarations` cannot be named, as `$external` cannot.
- A `declare_only_in` instance's destination is always an external package. The #1266 rule
  that "an access-rule instance with an external package destination takes no exception"
  applies to it. Its reason holds here too: the exception's file-pair form cannot name a
  package. Narrow the policy instead, by listing the member in `declare_only_in` or by
  removing the declaration.

An `[[exceptions]]` entry that names a `declare_only_in` rule is still accepted, as for any
access rule, and matches none of its instances.

**Explain.** `trellis_rules_explain` and `trellis rules explain` select a declaration instance
by its rule, target and destination, as any instance with a destination
([MCP amendment](../mcp-readonly-pilot-contract/1266-access-rule-destinations.md)). No MCP
schema or description changes.

**Rules diff.** A declaration instance is a pair, identified by its rule, its crate root's
`{language,path}` and its portable package destination ([#1373](1373-rules-diff.md#identity)).
A declaration change is never unconfirmed. The instance follows from the captured manifests
and the crate root's proof, never from the crate root's references or semantic evidence. So the
guards that hold back an evidence-derived pair (`partialFile`, `unknownRise`, `unknown` and
`semanticEvidence`) cannot hide it. A declaration that appears is `new`, and one that
disappears is `fixed`. The diff recognizes one by its shape: an external package destination
with no references and no evidence, which no reference edge has. A member manifest that
stops parsing proves no member, so its declarations disappear on that side, as a package
that stops being proved does.

**Ratchet.** `tools/rules-ratchet.py` counts declaration instances, a `$declarations` one
included. It counts them in `deviatingReferencesByRule` under their rule, the crate root's path
and the package as destination JSON, with 0 references, and the record's schema is
unchanged. `$declarations` is the one `$` rule with a package destination that it counts: like
an access rule, it judges which members may declare a package, and leaving it out would
blind the ratchet to the deviation the policy exists for. `$external` rows stay uncounted. A
new declaration deviation fails as a new deviating pair and raises `deviatingPairs`. It
never adds deviating references and is never lost coverage. A pair with a package
destination is never a `within` pair, even when its two layers are one.

**Not covered.** `package.json` declarations are deferred to a later follow-up.
