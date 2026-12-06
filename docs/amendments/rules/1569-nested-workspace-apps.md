# Amendment (#1569): a nested Cargo workspace is an app

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569)
- **Owner ruling:** treat a nested workspace as a separate app, the way Trellis already treats the TypeScript code versus the Rust code in one checkout, and still find API interactions such as HTTP calls between the apps; without a rules file of its own it is its own single layer ([rulings of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7458955068), items 2 and 3); one app per nested workspace, unless its own rules file defines several; the root rules file may absorb a nested workspace by a hidden layer or an authored app; the implicit layer is named `<root>` ([answers of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7459462392), items 2, 4 and 6)
- **Date:** 2026-12-06
- **Ratification:** proposed, for the owner's review with the [design note](../../design/1569-nested-workspace-apps.md), whose builder decision 4 this text follows; not built
- **Amends:** [Amendment (#783): apps and per-app layers](../../rules.md#amendment-783-apps-and-per-app-layers), [Implementation notes (#784)](../../rules.md#implementation-notes-784), [Start with reviewed layers](../../rules.md#start-with-reviewed-layers)

This changes "A nested Cargo package that is not a workspace member is not detected" and
the outcome-table row "Nested `Cargo.toml` that is not a workspace member: no app; never
parsed for identity". A nested workspace root, as
[the proof amendment](1569-nested-workspace-roots.md) defines it, is now an app.

**Detection.** A retained nested `Cargo.toml` that is a workspace root detects one app of
kind `cargo`, the *nested app*, for the whole nested workspace:

| Field | Value |
| --- | --- |
| `name` | its `package.name`; the manifest's directory when it has no `[package]` |
| `manifest` | the nested root manifest |
| `roots` | that manifest's directory |
| `entries` | the binary target names of its package and of its members |
| `source` | `manifest` |

It is an app with or without a binary target. No other manifest under its root detects an
app: not its members, and not a `package.json`, `pyproject.toml`, `pom.xml` or Gradle
build file. A nested workspace is split into several apps only by `[apps]` tables in
[its own rules file](1569-nested-rules-files.md). A nested workspace inside another is its
own nested app. A nested `Cargo.toml` that is neither a member of the root workspace nor
a workspace root detects no app, as before. A nested root manifest that is not valid TOML
is unread. The new outcome-table rows:

| Manifest | Outcome |
| --- | --- |
| Nested `Cargo.toml` with a `[workspace]` table, not a member of a workspace above it | app (`cargo`), a nested app |
| Any manifest under a nested app's root, outside a deeper nested app | no app; it belongs to the nested app |
| Any other nested `Cargo.toml` that is not a workspace member | no app |

**Absorbing a nested workspace.** The rules file that governs the directory above a nested
workspace root may keep it as plain files of its own scope, by either existing rule:

- a `display = "hidden"` layer of that file selects the nested root manifest (#783),
  which keeps fixture crates with a `[workspace]` table from becoming apps;
- an authored app of that file has a root at or above the nested root (#794).

An absorbed nested workspace is no app, and a rules file at its root is not read. Each
nested root manifest is judged on its own. Proof of its crate roots and resolution of its
references do not depend on any of this.

**Scopes.** Every indexed file is governed by exactly one rules file: the file of the
innermost nested app whose root contains it, or the root file. That set of files is the
rules file's *scope*.

- No layer of a rules file assigns a file outside its scope, whatever its `paths` match.
  This narrows "Path assignment uses the most specific matching patterns" to the files of
  the scope.
- A nested app with no rules file of its own has one implicit layer: ordered, visible,
  named by the root's checkout-relative path (`drivers/pyrefly`), holding every file of
  its scope. Those files are assigned. No other policy applies inside it.
- The table of zero, one, or two or more apps in #783 counts the apps of the rules file's
  own scope. A root file with one app of its own and any number of nested apps keeps the
  "exactly one" row: `app` stays optional and an omitted `app` means that app. A layer's
  `app` and `apps` name apps of the scope only.

**References between a nested app and another app.** A reference resolves across the
boundary only through a declared dependency
([proof amendment](1569-nested-workspace-roots.md)) or by another language's own rules.
Such a pair is a pair between layers that share no app: `unknown` with reason `cross_app`
under `$layers`, counted under `noApp`, as #783 ruling 4 says of any two apps, unless the
source's app declares `may_use` (#1131). Access rules judge it as they judge any pair.

**API interactions.** Interface extraction does not change. A nested app is an app of the
effective inventory, so a matched call between it and another app is an `interfaces[]`
pair of the Architecture summary, `trellis_endpoints` lists its routes and takes its name
or manifest path as `app`, and two apps including a nested one are enough to open
extraction.

**Output.** No shape changes. `apps[]` of the check, the Architecture summary and
`trellis_workspace_describe` gain one entry per nested app, in manifest-path order with the
other detected apps. Instances inside it carry its layer name and count under it.
`trellis_rules_for` answers a path under a nested root with that app and layer.
`toolVersion` is unchanged.
