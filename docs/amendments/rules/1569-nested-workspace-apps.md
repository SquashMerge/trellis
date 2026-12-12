# Amendment (#1569): a nested Cargo workspace is an app

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569)
- **Owner ruling:** treat a nested workspace as a separate app, the way Trellis already treats the TypeScript code versus the Rust code in one checkout, and still find API interactions such as HTTP calls between the apps; without a rules file of its own it is its own single layer ([rulings of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7458955068), items 2 and 3); one app per nested workspace, unless its own rules file defines several; the root rules file may absorb a nested workspace by a hidden layer or an authored app; the implicit layer is named `<root>` ([answers of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7459462392), items 2, 4 and 6)
- **Date:** 2026-12-06
- **Ratification:** Ratified by the owner on 2026-12-10, approving the design note's builder decisions 9 (only authored `[apps]` make apps inside a nested workspace), 11 (absorption is one rule at every level, deeper candidates judged on their own) and 12 (app detection reads the resolver's proof of nested roots), with the [design note](../../design/1569-nested-workspace-apps.md); built in PR #1634, text cleared by Prime2 at 0ddbbc1e. On 2026-12-10 the supervisor corrected the `rules for` Output sentence to list every reachable layer with the check's verdict, completing the ratified #1376 Answer ("each layer") under the owner's ruling 2 (cross-app unless `may_use`), after trellisbot review 6275543631
- **Amends:** [Amendment (#783): apps and per-app layers](../../rules.md#amendment-783-apps-and-per-app-layers), [Implementation notes (#784)](../../rules.md#implementation-notes-784), [Start with reviewed layers](../../rules.md#start-with-reviewed-layers), [#1376: `rules for`, inputs and bounds](1376-rules-for.md#inputs-and-bounds), [#1376: `trellis_rules_for`](../mcp-readonly-pilot-contract/1376-rules-for.md#the-tool)

**Changed:** "A nested Cargo package that is not a workspace member is not detected", the
outcome-table row "Nested `Cargo.toml` that is not a workspace member: no app; never
parsed for identity", which apps the #783 table counts, and which files a layer's `paths`
can assign. **Preserved:** how every other manifest detects an app, including the members
of the checkout's root workspace (#784); the hidden-layer rule (#783) and authored-app
shadowing (#794); `cross_app` and `may_use`; interface extraction.

## Detection

**Eligibility is the proof's.** A nested `Cargo.toml` is a *nested app candidate* exactly
when [the proof amendment](1569-nested-workspace-roots.md) proves it as a nested root. A
nested root that is not disjoint is no app, and its files stay ordinary files of the scope
around it. Detection reads this from the same model the resolver uses, so the two never
disagree about `members`, `exclude` or a malformed pattern.

A candidate that is not absorbed (below) detects one app of kind `cargo`, the *nested
app*, for its whole workspace:

| Field | Value |
| --- | --- |
| `name` | its `package.name`; the manifest's directory when it has no `[package]` |
| `manifest` | the nested root manifest |
| `roots` | that manifest's directory |
| `entries` | the binary target names of its package and of its members |
| `source` | `manifest` |

It is an app with or without a binary target. No other manifest under its root detects an
app: not its members, and not a `package.json`, `pyproject.toml`, `pom.xml` or Gradle
build file. A nested workspace has other apps only through `[apps]` tables in
[its own rules file](1569-nested-rules-files.md). The new outcome-table rows:

| Manifest | Outcome |
| --- | --- |
| Nested `Cargo.toml` that is a nested app candidate | app (`cargo`), a nested app, unless absorbed |
| Nested `Cargo.toml` with a `[workspace]` table that is not valid TOML or cannot be read | unread |
| Any manifest under a nested app's root, outside a deeper nested app | no app; it belongs to the nested app |
| Any other nested `Cargo.toml` that is not a workspace member | no app |

## Absorbing a nested workspace

One rule, at every level. The rules file that governs the directory above a candidate
absorbs it when:

- a `display = "hidden"` layer of that file selects the candidate's root manifest (#783),
  which keeps fixture crates with a `[workspace]` table from becoming apps; or
- an authored app of that file has a root at or above the candidate's root (#794).

An absorbed workspace is no app. Its files are plain files of the absorbing file's scope,
and a rules file at its root is not read. A candidate inside an absorbed workspace is then
judged by the same absorbing file, on its own: an authored root above both absorbs both,
and a hidden layer absorbs only the manifests it selects. Proof of crate roots and
resolution of references do not depend on any of this.

## Scopes

Every indexed file is governed by exactly one rules file: the file of the innermost nested
app whose root contains it, or the root file. That set of files is the rules file's
*scope*. A path's scope depends only on the retained manifests, and the rules files, at
its ancestor directories.

- No layer of a rules file assigns a file outside its scope, whatever its `paths` match.
  This narrows "Path assignment uses the most specific matching patterns" to the files of
  the scope.
- A nested app with no rules file of its own has one implicit layer: ordered, visible,
  named by the root's checkout-relative path (`drivers/pyrefly`), holding every file of
  its scope. Those files are assigned. No other policy applies inside it.
- A rules file's checkout-wide rules read its own scope. For the root file and a nested
  app that is not absorbed: a `[[centralize]]` rule counts no client call of the nested
  app as an owner; the #1269 declaration policy checks none of its members, and a
  `declare_only_in` name that names only such a member is a `reference` error;
  `$unassigned` counts none of its files. For a nested workspace the root file absorbs,
  none of this changes: its files, calls and members are the root scope's.
- Layer protection is the exception, as before any scope existed: an access rule with a
  `{layer}` selector and `$non_production` judge every reference into the layer, a #1271
  structural import included, whatever scope its source is in.
- The table of zero, one, or two or more apps in #783 counts the apps of the rules file's
  own scope. A root file with one app of its own and any number of nested apps keeps the
  "exactly one" row. A layer's `app` and `apps` name apps of the scope only.

## References and API interactions

A reference resolves between a nested app and another app only through a declared
dependency ([cross-workspace dependencies](1569-cross-workspace-dependencies.md)) or by
another language's own rules. Such a pair is a pair between layers that share no app:
`unknown` with reason `cross_app` under `$layers`, counted under `noApp`, as #783
ruling 4 says of any two apps, unless the source's app declares `may_use` (#1131). Access
rules judge it as they judge any pair.

Interface extraction does not change. A nested app is an app of the effective inventory,
so a matched call between it and another app is an `interfaces[]` pair of the
Architecture summary, `trellis_endpoints` lists its routes and takes its name or manifest
path as `app`, and two apps including a nested one are enough to open extraction.

## Output

No shape changes. `apps[]` of the check, the Architecture summary and
`trellis_workspace_describe` gain one entry per nested app, in manifest-path order with the
other detected apps. Instances inside it carry its layer name and count under it.
`trellis_rules_for` answers a path under a nested root with that app and layer, still
without a whole-checkout projection. Besides each asked path's stored role (#1376), it reads
the head's retained `Cargo.toml` files, charged by their stored length against the
architecture read's bound before they are loaded, and decides absorption from them as the
check does; a root layer named like an implicit layer is the check's located `ambiguity`
error. Only the nested app candidates' manifests are judged there, so an ordinary manifest
elsewhere cannot change a path's answer. `references` lists every layer a reference from
the path can reach, the rules file's layers and each active nested app's implicit layer,
each with the verdict `rules check` gives: across scopes, `cross_app` unless the source's
authored app declares `may_use` of that layer; a nested app declares none until it has a
rules file of its own. For a nested path, `access` lists only the root rules that protect a
layer. The tool description and the first limitation say that verdicts come from
the rules file, the paths and the head's `Cargo.toml` files. That description is catalog
text, so `toolVersion` becomes **55**, as [#1455](../mcp-readonly-pilot-contract/1455-catalog-budget.md)
requires of any catalog change; `rulesForVersion` (`rules-for:v1`) and every schema are
unchanged except describe's `toolVersion` const.
