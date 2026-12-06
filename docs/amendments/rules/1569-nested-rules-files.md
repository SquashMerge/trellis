# Amendment (#1569): a nested app's own rules file

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569)
- **Owner ruling:** a nested app may carry its own `.trellis/rules.toml`, which gives it its own layers; without one it is its own single layer; Trellis's own nested apps should get rules files ([rulings of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7458955068), items 3 and 4); a nested rules file may contain whatever a rules file can contain, including apps, which then replace the one app per nested workspace; its layers are reported as `<root>:<name>` ([answers of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7459462392), items 2, 5 and 6)
- **Date:** 2026-12-06
- **Ratification:** proposed, for the owner's review with the [design note](../../design/1569-nested-workspace-apps.md), whose builder decisions 5 to 11 this text follows; not built
- **Amends:** [One code snapshot, separately identified configuration](../../rules.md#one-code-snapshot-separately-identified-configuration), [Start with reviewed layers](../../rules.md#start-with-reviewed-layers), [Roles and constraints](../../rules.md#roles-and-constraints), [External package policy](../../rules.md#external-package-policy), [Reviewed exceptions, not count baselines](../../rules.md#reviewed-exceptions-not-count-baselines), [Amendment (#794): authored apps](../../rules.md#amendment-794-authored-apps), [Amendment (#855): interface wrappers](../../rules.md#amendment-855-interface-wrappers), [Amendment (#988): test features](../../rules.md#amendment-988-test-features), [Amendment (#1131): import specifier mappings and declared cross-app use](../../rules.md#amendment-1131-import-specifier-mappings-and-declared-cross-app-use)

A [nested app](1569-nested-workspace-apps.md) with no rules file is one implicit layer.
This amendment lets it carry a complete rules file, `<root>/.trellis/rules.toml`, where
`<root>` is the nested app's root. It changes "The one current-file exception is root
`.trellis/rules.toml`", and it says how every key of the rules grammar reads in a file
that is not at the checkout root. It also governs how the keys that
[#1266](1266-access-rules.md), [#1267](1267-unassigned-forbid.md),
[#1268](1268-non-production-layers.md), [#1269](1269-dependency-declarations.md) and
[#1273](1273-centralize.md) add read in such a file; their own rules are unchanged.

## Which files are read

The root file is read first, as before, and it alone decides whether there are rules:
without it, check and explain still fail `rules_not_found`. Then, for each nested app that
is not absorbed, `<root>/.trellis/rules.toml` is read once, live, through the same bounded
read. A nested file can absorb a deeper nested workspace, so the files are read from the
outside in. A missing file leaves the implicit layer. A file at the root of an absorbed
nested workspace is not read, and the check says so in `limitations`. No other
`.trellis/rules.toml` below the checkout root is read.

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
6. **Two things cross scopes:** a rule that protects one of `F`'s layers judges every
   source in the checkout, and `may_use` names apps and layers of other files.

| Key | In a file `F` with root `R` |
| --- | --- |
| `version` | Required, `1`. |
| `[layers.<name>]` `paths` | Assign files of `F`'s scope only. Most-specific matching and ambiguity are decided among `F`'s layers. With a nested file the implicit layer is gone: a file of the scope that no layer selects is unassigned. |
| layer `order`, `shared`, `display`, `production` | As before, among `F`'s layers. Each file's orders are their own spaces, per app. |
| layer `app`, `apps` | Name apps of `F`'s scope. The #783 table counts those apps. A shared layer that omits `apps` serves every app of the scope. |
| layer `external` | Assigns the package to that layer for edges whose source is in `F`'s scope. |
| `[layer_policy]` | `peers` and `shared_outbound` apply between `F`'s layers. `unassigned = "forbid"` makes each unassigned production file of `F`'s scope a `$unassigned` instance. `unassignedFileCount` stays the checkout's total. |
| `[external_policy] deny` | Judges external edges whose source is in `F`'s scope. With `declarations = true`, it judges the Cargo declarations of the packages whose manifest is in the scope. |
| `[apps.<name>]` `roots` | `.` is `R`. In a nested file, an authored app shadows the nested app when a root is `.`, and otherwise stands beside it (#794); it absorbs a deeper nested workspace at or under its roots. This is how a nested workspace becomes several apps. |
| `[apps.<name>]` `may_use` | Declares what an app of `F`'s scope may use. The app key and each layer are looked up among `F`'s own names first, then among every reported name of the checkout; a name that matches several apps is `ambiguity`, and one that matches nothing is `reference`. |
| `[roles.<name>]`, `[[rules]]` | A role selects declarations in files of `F`'s scope. A rule's instances are those declarations, and its constraints count only targets a role of `F` selects. |
| `[[access_rules]]` with a `{layer}` selector | The layer is one of `F`'s. Each observed edge into it, from a source in any scope, is an instance. A source of another scope is in none of `F`'s layers, so only a glob of `allow_only_from` or `forbid_from` can list it; the globs are relative to `R`. |
| `[[access_rules]]` with a package, npm scope or endpoint selector | Judges edges and client calls whose source is in `F`'s scope. |
| `within`, `declare_only_in` | The calls between the files of `F`'s layer; the Cargo declarations of the packages whose manifest is in the scope. |
| `production = false` and `$non_production` | The layer is one of `F`'s. Each production reference into it from any scope is a `$non_production` instance, unless its source is in a `production = false` layer of any file. |
| `[[centralize]]` | Owners are counted among the client calls in `F`'s scope. An endpoint with one owner in each of two scopes is not a deviation of either. |
| `[[exceptions]]` | The target is a file of `F`'s scope, and the rule is one of `F`'s or `$layers`. A destination is a path under `R`, so a pair from a nested app into a file outside its root takes no exception. |
| `[interfaces] wrappers` | Shape the client calls in files of `F`'s scope. `app` names an app of the scope. |
| `test_features` | Gates reference sites in files of `F`'s scope. This replaces "The key applies to the whole checkout": scopes come from manifests and authored text, not from references, so nothing is circular. |
| `[[specifiers]]` | Map the specifiers of importing files in `F`'s scope. |

## References between scopes

A reference whose source and destination are governed by different files is between two
apps. Under `$layers` it is `unknown` with `cross_app`, unless the source's app declares
`may_use` of the destination's app in the source's own file; then it conforms when the
destination's layer is listed and deviates when it is not (#1131). In `may_use`, a nested
file names a root-file app or layer by its bare name, and any file names a nested file's
as `<root>:<name>`:

```toml
# drivers/pyrefly/.trellis/rules.toml
[apps.trellis-pyrefly-driver]
roots = ["."]
may_use = { trellis = ["shared"] }
```

## Precedence

The files of a scope take their layer, policy, roles, wrappers, test features, specifier
mappings and exceptions from the one file that governs them, so two files never set the
same thing for one file. A pair can be judged by a second file only through that file's
layer-protecting rules (6). Those add their own instances beside the source file's
`$layers` instance, as `$layers` and `$external` may both report one edge; neither
overrides the other, and an exception in one file excepts only that file's instances. When
the file above absorbs a nested workspace, that file governs its files.

## Identity

The descriptor stays
`{path:".trellis/rules.toml",source:"checkout-config",contentHash}`. Its `contentHash`
covers the root file's bytes and, in root order, each nested file read with its root, so
an edit to a nested file changes the hash and every `rulesHash` that carries it. As for
the root file, the code pin does not identify these bytes.

## Errors, bounds and lenient reads

A located error in a nested file names that file in its `path`. A file that cannot be
read is `read`, and one over the configuration byte bound is `too_large`; the byte bound
and the collection bounds are shared by the root file and every nested file. More than 64
nested files is `too_large` at the root file. The first error wins: the root file, then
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

## Not in this amendment

Rules edits write the root file only; an edit whose target is in a nested scope is refused
with a typed error. The proposal prompt and the browser do not draft or edit nested files.
An `[apps]` table cannot annotate a detected app without authoring it (#1131 unchanged),
so a root app authored at `.` to declare `may_use` absorbs every nested workspace.
