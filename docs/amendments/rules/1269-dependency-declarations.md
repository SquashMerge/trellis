# Amendment (#1269): the Rust dependency-declaration policy

- **Issue:** [#1269](https://github.com/SquashMerge/trellis/issues/1269)
- **Owner ruling:** F1b, option A: `declarations = true` on a `deny` entry adds declaration checking, and `declare_only_in` is a third access-rule mode, with member package names. The instance target is the declaring member's proved crate-root module (lib, else bin), the destination is the externalPackage, the evidence is `[]` and the manifest location comes via the package's ManifestEvidence, with no wire change. Folded in: a root `[workspace.dependencies]` entry alone isn't a declaration; excluded and non-member packages aren't checked; `declarations` is rejected on layer `external` selectors and with `stdlib = true`; a dev-table declaration has the test role, as a declaration-site rule; inherited, renamed and target-table forms are covered. package.json declarations are deferred (owner ruling 2026-11-20, item 4, on the Combine rules-language request; recorded on [#1269](https://github.com/SquashMerge/trellis/issues/1269))
- **Date:** 2026-11-20
- **Supervisor ruling:** on the review of [PR #1492](https://github.com/SquashMerge/trellis/pull/1492), 2026-12-02: a manifest that proves nothing is reported, not silent; a declaration change is definite only when the member's manifest is proved on both sides, and unconfirmed otherwise; a declaration pair lost with its manifest's proof is lost coverage in the ratchet; `declare_only_in` must be a nonempty list
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-11-20 ruling item 4 on #1269 (option A) and the supervisor's review rulings within it (declaration pairs definite only when their prerequisite manifests are proved on both sides; no exceptions for package destinations; the CLI-only unprovedManifests field).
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
plain ban. Precisely: each workspace member that declares the package gives one
`$declarations` instance per role, whatever number of entries declare it. The key is accepted
only on a `deny` entry for a Rust package with
`stdlib = false`. On a layer's `external` selector, beside `stdlib = true` or on another
language it is a located `invalid_rules` `selector` error, whatever its value. `$declarations`
is reserved with every `$` rule ID ([#1263](1263-reserve-dollar-prefix.md)), as `$external`
is.

**`declare_only_in`.** It is a third access-rule mode, beside `allow_only_from` and
`forbid_from` ([#1266](1266-access-rules.md)). Its value is a **nonempty** list of **member
package names**, at most 1,024; repeats deduplicate. An empty list is an error: a rule that
lets no member declare a package is a `declarations = true` ban, which says so. Each member
that declares a selected package gives one instance of the rule per package and role. The
instance `conforms` when the member is listed and `deviates` otherwise. The rule judges
declarations only, never a reference edge.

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

<a id="members-checked"></a>
*Amended by [#1569: a nested Cargo workspace root is proved from its own manifest](1569-nested-workspace-roots.md): the members checked are the proved members of every workspace root, and a `declare_only_in` name is every proved member of that name. (Proposed.)*

A root `[workspace.dependencies]` entry alone is not a declaration: only a member's
`workspace = true` entry declares it. Only the #772 members are checked, the root package
when it has `[package]` and the matched members that `exclude` does not name. An excluded
package and any other nested package are not checked.

**Representation.** One instance per rule, member, package and role, however many entries
of the member's manifest declare the package in that role:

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
described too. All the member's entries for the package in that role are rows of its one
instance: for example, a package in two tables, or under a plain and a renamed key.

**A manifest that proves nothing.** With a declaration policy, a captured manifest that a
package or member needs and that proves nothing is reported, never silently dropped. That
is a root `Cargo.toml` that is unreadable, does not parse, has an unreadable `[workspace]` or
has a `[package]` that is not a proved package. It is also a member manifest, one the root's
`members` match and `exclude` does not name, that is unreadable, does not parse or is not a
proved package. Its declarations cannot be judged and give no instance. Instead:

- one limitation counts these manifests: "Declaration rules: N Cargo manifest(s) could not
  be read or proved as a workspace package; their declarations were not judged.";
- the CLI's check payload lists them as `unprovedManifests:[{sourceSetId,path}]`, in
  source-set and path order, empty without a declaration policy. Like `unjudgedCalls`
  ([#1475](1475-ratchet-unjudged-calls.md)), MCP leaves the field out and answers only the
  limitation. The rules diff and the ratchet read it. The MCP wire is unchanged.

The list is checkout-wide; a source filter does not narrow it.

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

<a id="rules-diff"></a>
**Rules diff.** A declaration instance is a pair, identified by its rule, its crate root's
`{language,path}` and its portable package destination ([#1373](1373-rules-diff.md#identity)).
The instance follows from the captured manifests and the crate root's proof, never from the
crate root's references or semantic evidence. So the guards that hold back an evidence-derived
pair (`partialFile`, `unknownRise` and `semanticEvidence`) do not apply to it. Instead:

- A declaration pair's **prerequisite manifests** are the declaring member's own manifest
  and its source set's root manifest. On the side that has the instance they are read from
  the package's descriptor: every manifest its `ManifestEvidence` cites, which includes the
  declaring member's whatever its crate root's path (a `[lib] path` outside the member's
  directory included), and the root manifest. A manifest another member uses to declare the
  same package is cited too, so the set can be larger than needed but never smaller.
- Manifests compare by path, not source set, as the diff's identities do, so the rule holds
  across two worktrees ([#1459](1459-base-workspace.md)) too.
- When none of them is in the lacking side's `unprovedManifests`, the declaration's absence
  there is proved: a declaration that appears is `new`, and one that disappears is `fixed`.
- Otherwise the member's declarations could not be judged on that side, so the change is
  `unconfirmed` with the reason `unknown`. That holds for a member manifest or a root
  manifest that stops parsing (a direct or an inherited declaration), and for one that is
  repaired: a declaration it shows again is not new.
- When the descriptor cites no manifest, the prerequisites are unknown, and any manifest in
  the lacking side's `unprovedManifests` makes the change unconfirmed.
- The check reads the cited set only for a changed declaration pair and only when the lacking
  side lists an unproved manifest, so a clean change costs nothing more, and it is decided
  once a package and direction, whatever number of its pairs change.

*Amended by [#1569: a nested Cargo workspace root is proved from its own manifest](1569-nested-workspace-roots.md): a declaration's own nested workspace root, the one its member belongs to, is a prerequisite too, direct or inherited; when it is retained on the lacking side, cannot be read or parsed or still has a `workspace` key, and is not a proved root there, the change is unconfirmed. A root that is gone, or whose `workspace` key was removed, is a membership change. (Proposed.)*

The diff recognizes a declaration instance by its shape: an external package destination
with no references and no evidence, which no reference edge has. This narrows the supervisor's
first ruling, which made every declaration change definite.

<a id="ratchet"></a>
**Ratchet.** `tools/rules-ratchet.py` counts declaration instances, a `$declarations` one
included. It counts them in `deviatingReferencesByRule` under their rule, the crate root's path
and the package as destination JSON, with 0 references, and the record's schema is
unchanged. `$declarations` is the one `$` rule with a package destination that it counts: like
an access rule, it judges which members may declare a package, and leaving it out would
blind the ratchet to the deviation the policy exists for. `$external` rows stay uncounted. A
new declaration deviation fails as a new deviating pair and raises `deviatingPairs`. It
never adds deviating references. A recorded declaration pair, a package destination with 0
references, that is gone is lost coverage when one of its prerequisite manifests is in the
measurement's `unprovedManifests` and not in the record's: the declaration vanished
unjudged, not fixed. The root manifest is always a prerequisite. The others are recorded once
a package, in `declarationManifestsByPackage`, keyed by the destination JSON: the manifests
the package's descriptor cites, as the diff reads them, so the record grows with the
manifests, not with members times manifests. The comparison reads each package's list at
most once, and not at all when no manifest newly proves nothing. A package whose descriptor cites no manifest is
recorded as `null`, which means any newly unproved manifest counts; so does a package the
record does not list. The record keeps `unprovedManifests` and
`declarationManifestsByPackage` only when they are not empty, so a record without them reads
as before. Any other gone
declaration pair is a notice. A pair with a package destination is never a `within` pair,
even when its two layers are one.

*Amended by [#1569: a nested Cargo workspace root is proved from its own manifest](1569-nested-workspace-roots.md): a recorded declaration pair that is gone is lost coverage also when its member's own nested workspace root was proved in the record and, in the measurement, is retained, cannot be read or parsed or still has a `workspace` key, and is not proved. (Proposed.)*

**Not covered.** `package.json` declarations are deferred to a later follow-up.
