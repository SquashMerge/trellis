# Amendment (#1569): a nested app's own rules file

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569)
- **Owner ruling:** a nested app may carry its own `.trellis/rules.toml`, which gives it its own layers; without one it is its own single layer; Trellis's own nested apps should get rules files ([rulings of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7458955068), items 3 and 4); a nested rules file may contain whatever a rules file can contain, including apps, which then replace the one app per nested workspace; its layers are reported as `<root>:<name>` ([answers of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7459462392), items 2, 5 and 6)
- **Date:** 2026-12-06
- **Ratification:** Ratified by the supervisor on 2026-12-17 under the owner's amendment-ratification delegation (2026-11-08). It implements the owner's #1569 rulings of 2026-12-06 (four rulings and six answers) and the 2026-12-17 ruling that a nested app's own file applies with no root file, following the merged design note (#1580). Prime's source review cleared slice 4 (issuecomment-7828628431). Later slices (5–7) amend this text in their own PRs.
- **Amends:** [One code snapshot, separately identified configuration](../../rules.md#one-code-snapshot-separately-identified-configuration), [Start with reviewed layers](../../rules.md#start-with-reviewed-layers), [Roles and constraints](../../rules.md#roles-and-constraints), [External package policy](../../rules.md#external-package-policy), [Reviewed exceptions, not count baselines](../../rules.md#reviewed-exceptions-not-count-baselines), [Amendment (#794): authored apps](../../rules.md#amendment-794-authored-apps), [Amendment (#855): interface wrappers](../../rules.md#amendment-855-interface-wrappers), [Amendment (#988): test features](../../rules.md#amendment-988-test-features), [Amendment (#1131): import specifier mappings and declared cross-app use](../../rules.md#amendment-1131-import-specifier-mappings-and-declared-cross-app-use), [Exceptions (#1266)](1266-access-rules.md#exceptions), [Scope (#1267)](1267-unassigned-forbid.md#scope), [Exceptions (#1268)](1268-non-production-layers.md#exceptions)

A [nested app](1569-nested-workspace-apps.md) with no rules file is one implicit layer.
This amendment lets it carry a complete rules file, `<root>/.trellis/rules.toml`, where
`<root>` is the nested app's root, and says how every key of the rules grammar reads in a
file that is not at the checkout root.

**Changed:** "The one current-file exception is root `.trellis/rules.toml`"; in #794, that
a detected app survives outside the authored roots (not in a nested file); in #988, "The
key applies to the whole checkout"; in #1131, which apps `may_use` may name; in
[#1267](1267-unassigned-forbid.md), "Layer assignment is checkout-wide"; in
[#1266](1266-access-rules.md) and [#1268](1268-non-production-layers.md), which file holds
an exception. **Preserved:** the grammar, shapes, bounds and errors of every key; every
verdict rule; that every instance which takes an exception still takes one. The keys of
[#1269](1269-dependency-declarations.md) and [#1273](1273-centralize.md) keep their rules
and are scoped by the table below.

## Which files are read

The root file is read first, as before. **A nested app's own file applies with or without
it** (owner ruling 2026-12-17, replacing the design's answer to its question 2): with no root
file, each nested app is governed by its own file, and every other file of the checkout is
ungoverned, as with no rules file today: it has no layer, no `$layers` row and no deviation.
Only with neither a root file nor any nested file read are there no rules (`rules_not_found`).
With no root file nothing is absorbed, so every nested app is active. Then, for each nested
app that is not absorbed, `<root>/.trellis/rules.toml` is
read once, live, through the same bounded read. A nested file can absorb a deeper nested
workspace, so the files are read from the outside in. A missing file leaves the implicit
layer. A file at the root of an absorbed nested workspace is not read, and the check says
so in `limitations`. No other `.trellis/rules.toml` below the checkout root is read.

**One capture per read.** The root file, the nested files and the scope map they give
against the pinned snapshot's manifests are captured once. That one bundle, with its one
`contentHash`, serves the reference projection, rules preparation, the Architecture
owner's core and app assignment, `rules for` and each side of a diff.

## One rule for every key

A rules file `F` with root `R` governs its **scope**: the indexed files under `R` that
are in no nested app below `R`. The root file has `R = .`.

1. **The grammar is the root file's.** A nested file takes the same closed top-level keys,
   with the same shapes, bounds and errors.
2. **Paths are relative to `R`.** Every path and glob in `F` is read from `R`, and the
   [path pattern](../../rules.md#path-patterns) rules already keep it under `R`.
   `src/stream.rs` in `drivers/pyrefly/.trellis/rules.toml` is
   `drivers/pyrefly/src/stream.rs`.
3. **Names are local.** A layer, app, role and rule ID need only be distinct within `F`,
   and a name written in `F` means `F`'s own. In results a nested file's layers, authored
   apps and rule IDs are reported as `<R>:<name>`; the root file's are reported bare, and
   so are detected apps and the reserved `$` rules. A reported rule ID longer than 256
   bytes is a located `too_large` error.
4. **What `F` declares applies to its scope.** It assigns, selects and judges the files
   of its scope and the references and calls whose source is one of them.
5. **Nothing is inherited.** No key of the root file applies in a nested scope. A nested
   scope has its own `[layer_policy]`, deny list, test features and so on, or the
   defaults.
6. **Three things cross scopes:** a rule that protects one of `F`'s layers judges every
   source in the checkout; `may_use` names apps of other files and their layers; and the
   root file holds the exceptions for pairs that leave a file's root.

| Key | In a file `F` with root `R` |
| --- | --- |
| `version` | Required, `1`. |
| `[layers.<name>]` `paths` | Assign files of `F`'s scope only. Most-specific matching and ambiguity are decided among `F`'s layers. With a nested file the implicit layer is gone: a file of the scope that no layer selects is unassigned. |
| layer `order`, `shared`, `display`, `production` | As before, among `F`'s layers. Each file's orders are their own spaces, per app. |
| layer `app`, `apps` | Name apps of `F`'s scope. The #783 table counts those apps. A shared layer that omits `apps` serves every app of the scope. |
| layer `external` | Assigns the package to that layer for edges whose source is in `F`'s scope. |
| `[layer_policy]` | `peers` and `shared_outbound` apply between `F`'s layers. `unassigned = "forbid"` makes each unassigned production file of `F`'s scope a `$unassigned` instance. `unassignedFileCount` stays the checkout's total. |
| `[external_policy] deny` | Judges external edges whose source is in `F`'s scope. With `declarations = true`, it judges the Cargo declarations of the packages whose manifest is in the scope. |
| `[apps.<name>]` `roots` | `.` is `R`. In the root file, #794 is unchanged. In a nested file, the authored apps **replace** the detected nested app, whether one table or several: they are the scope's apps, and a file of the scope outside every authored root is in no app. An authored root absorbs a deeper nested workspace at or under it. |
| `[apps.<name>]` `may_use` | Declares what an app of `F`'s scope may use. The key names one app: an app of `F` by its local name, or any app of the checkout by its reported name. A key that matches two or more distinct apps is `ambiguity`; a root-file app, whose local and reported names are the same, is one app. A key that matches none is `reference`. Each listed layer is then looked up among **that app's** layers, by the name its own file gives it; a name that is no layer of that app is `reference` (#1131). |
| `[roles.<name>]`, `[[rules]]` | A role selects declarations in files of `F`'s scope. A rule's instances are those declarations, and its constraints count only targets a role of `F` selects. |
| `[[access_rules]]` with a `{layer}` selector | The layer is one of `F`'s. Each observed edge into it, from a source in any scope, is an instance. A source of another scope is in none of `F`'s layers, so only a glob of `allow_only_from` or `forbid_from` can list it. The globs are relative to `R`: the root file's can list a nested source, and a nested file's cannot list a source outside `R`, so under a nested `allow_only_from` every outside source deviates and a nested `forbid_from` cannot name one. Test sites, same-layer sources and unproved destinations are handled as #1266 says. |
| `[[access_rules]]` with a package, npm scope or endpoint selector | Judges edges and client calls whose source is in `F`'s scope. |
| `within`, `declare_only_in` | The calls between the files of `F`'s layer; the Cargo declarations of the packages whose manifest is in the scope, the names being proved members whose manifest is in the scope. |
| `production = false` and `$non_production` | The layer is one of `F`'s. Each production reference into it from any scope is a `$non_production` instance, unless its source is in a `production = false` layer of any file. |
| `[[centralize]]` | Owners are counted among the client calls in `F`'s scope. An endpoint with one owner in each of two scopes is not a deviation of either. A resource rule in any file read opens interface extraction, also in a checkout with one app. |
| `[[exceptions]]` | See [Exceptions](#exceptions). |
| `[interfaces] wrappers` | Shape the client calls in files of `F`'s scope. `app` names an app of the scope. |
| `test_features` | Gates reference sites in files of `F`'s scope. This replaces "The key applies to the whole checkout": scopes come from manifests and authored text, not from references, so nothing is circular. |
| `[[specifiers]]` | Map the specifiers of importing files in `F`'s scope. |

## References between scopes

A reference whose source and destination are governed by different files is between two
apps. Under `$layers` it is `unknown` with `cross_app`, unless the source's app declares
`may_use` of the destination's app in the source's own file; then it conforms when the
destination's layer is listed and deviates when it is not (#1131). The layers are the
destination app's, so this means the root app's `shared` even when the nested file has a
`shared` of its own:

```toml
# drivers/pyrefly/.trellis/rules.toml
[apps.driver]
roots = ["."]
may_use = { trellis = ["shared"] }
```

## Reported names

A nested file's layers, authored apps and rule IDs are reported as `<R>:<name>`.
Internally each declaration is identified by its file and its local name. Two declarations
of one kind with the same reported name, such as a root-file layer literally named
`drivers/pyrefly:stream` beside that nested layer, are a located `ambiguity` error at the
declaration read later, outside in.

## Exceptions

A pair exception names a rule and an exact file pair, as before, and every instance that
takes an exception today still takes one. An exception for a `[[rules]]` instance names
one declaration and no destination, as before, and is written in the file that declares
the rule. Which file holds a pair exception:

| Instance | Both ends under the rule-owning file's root | An end outside it |
| --- | --- | --- |
| `$layers`, also when `may_use` judges it | the source's file | the root file |
| an access rule with a `{layer}` selector, or `$non_production` | the file that declares the rule or the layer | the root file |
| any other authored rule | the file that declares the rule | cannot arise: such a rule judges its own scope |

In a nested file, an exception's paths are relative to `R` and its rule is one of that
file's, `$layers` or `$non_production`. In the root file, paths are checkout-relative, so
they can name any file, and the rule may also be a nested file's by its reported ID. An
exception whose pair belongs in another file by this table is a located `reference` error.

## Precedence

The files of a scope take their layer, policy, roles, wrappers, test features and
specifier mappings from the one file that governs them, so two files never set the same
thing for one file. A pair can be judged by a second file only through that file's
layer-protecting rules. Those add their own instances beside the source file's `$layers`
instance, as `$layers` and `$external` may both report one edge; neither overrides the
other, and an exception excepts only the instances of the rule it names. When the file
above absorbs a nested workspace, that file governs its files.

## Identity

The descriptor stays
`{path:".trellis/rules.toml",source:"checkout-config",contentHash}`. Its `contentHash`
covers the root file's bytes and, in root order, each nested file read with its root
and each nested app left with its implicit layer, so
an edit to a nested file changes the hash and every `rulesHash` that carries it. With no
root file the hash covers the nested files alone, marked as having no root file, so adding
or removing a nested file, or adding a root file that declares nothing, changes it. As for
the root file, the code pin does not identify these bytes.

## Errors, bounds and lenient reads

A located error in a nested file names that file in its `path`. A file that cannot be
read is `read`, and one over the configuration byte bound is `too_large`; the byte bound
and the collection bounds are shared by the root file and every nested file. More than 64
nested files is `too_large` at the root file (with no root file, at the first nested file
past the bound). The first error wins: the root file, then
the nested files in root order. Evaluation is atomic, as before: one invalid nested file
fails check, explain, `rules for` and the diff with no partial result.

A references read stays lenient, per file: a missing or invalid nested file names no test
feature and maps no specifier for its scope, and an invalid root file absorbs nothing.

## Wire

- The `RuleDiagnostic` `path` of the MCP output schemas, now the constant
  `.trellis/rules.toml`, becomes a checkout-relative path.
- Each `Governance` of `trellis_rules_for` gains `scope`: null for a path the root file
  governs, else `{root, rulesFile, layerPolicy, denied}`, where `rulesFile` is the nested
  file's path or null with the implicit layer. The top-level `rulesFile`, `layerPolicy`
  and `denied` stay the root file's. `rulesForVersion` becomes `rules-for:v2`.
- Layer names, rule IDs and app names carry reported names in the fields they already
  have. No other shape changes.

These two shape changes change the catalog text, so the implementing change takes the next
free `toolVersion` at the time it lands; no number is fixed here. It amends the MCP
contract with the two shapes and the `tools/list` frames it measures against the
then-current catalog, which must stay inside the existing budget.

## Slice 4

Slice 4 builds the bundle, its identity, errors and bounds, and of the grammar the keys that
assign and judge layers: `version`, `[layers]` (`paths`, `order`, `shared`, `display`, `app`,
`apps`), `[layer_policy]`, `[apps]` with `roots` and `may_use`, and `$layers` exceptions.
A nested file that writes any other key is a located error in that file that names slice 5,
never ignored: `[external_policy] deny`, a layer's `external` or `production = false`,
`[roles]`, `[[rules]]`, `[[access_rules]]`, `[[centralize]]`, `[interfaces] wrappers`,
`test_features` and `[[specifiers]]`. A layer's `production = false` is among them because
`$non_production` is an access rule, which crosses scopes and is evaluated with the access
rules.

**Which revision decides the nested apps.** Each read captures the bundle against the
retained `Cargo.toml` files of the revision it reads: a check, an explanation or a summary at
an older retained pin sees the nested apps that revision had, under the rules files they have
now. A rules diff captures each side's bundle at its own revision (across two worktrees, each
worktree's head), so a nested app that only one side has is compared under its own file.
`rules for` reads the head. A proposed root file (a `patch` of it, or a rules edit) is read
with the nested files of the bundle it changes.

**Every reader.** The browser's Architecture summary and its layer inventory list every
layer of the bundle by reported name, a nested file's included, and a nested file's layers
alone open the summary when the root file declares none. The workbench metrics population
hides a file through the hidden layers of the rules file that governs it: a root-file glob
into a nested app hides nothing there, and a nested app with an implicit layer hides
nothing. A references read is lenient per file: when only a nested file does not load, the
root file's own mappings still apply, from the same capture.

## Not in this amendment

- **Proposals.** A `patch` that touches a nested app's rules file is refused with
  `invalid_request: proposal_unsupported`, alone or mixed with source hunks, until a later
  change applies it in memory as the root file's hunks are applied. It is never ignored.
- Rules edits write the root file only; an edit whose target is in a nested scope is
  refused with a typed error. The proposal prompt and the browser do not draft or edit
  nested files. With no root file there is none to edit: the browser's rules inventory is
  not found, a `patch` may add the root file, and the proposal prompt shows no root file.
- An `[apps]` table cannot annotate a detected app without authoring it (#1131 unchanged),
  and an app authored at `.` absorbs every nested workspace below it. So a file whose app
  must declare `may_use` of a workspace below it authors that app at a root that does not
  cover the workspace, or authors the workspace's apps itself.
