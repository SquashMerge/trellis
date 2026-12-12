# Amendment (#1376): `rules for`, what governs a path before an edit

- **Issue:** [#1376](https://github.com/SquashMerge/trellis/issues/1376)
- **Owner ruling:** Part 1, `rules_for(paths)`, ships first on its own `toolVersion` bump, as a new MCP tool `trellis_rules_for` and the CLI `trellis rules for --path …`, with the design's input and output shapes. Its verdicts come from `.trellis/rules.toml` and the paths alone; the head is read only for `evidenceBasis` and each existing file's stored role; app-name validity is left to `rules check` as a documented limitation (owner, 2026-12-03; recorded on [#1376](https://github.com/SquashMerge/trellis/issues/1376))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1376 rulings (new tool `trellis_rules_for`, Q2, Q12, the 253,952-byte test budget), with the reference-rules-only and `conditional` clarifications confirmed in review.
- **Amends:** [Start with reviewed layers](../../rules.md#start-with-reviewed-layers), [CLI JSON](../../rules.md#cli-json)

`rules for` answers "what governs this file?" before an agent edits it or adds it. For
each asked path, which need not exist, it gives the layer the path falls in, which layers
it may and may not reference and the policy key that decides each, the reference access
rules, roles and exceptions that apply to it, and its role. It is derived from the rules file and
the paths through the checker's own layer matching and `$layers` table, so its answer
cannot drift from what `rules check` enforces.

## Inputs and bounds

- **Paths.** 1 to 20 distinct checkout-relative file paths. Each is at most 4,096 bytes,
  with no empty, `.` or `..` segment, no leading `/`, backslash or NUL, and no `*` or `?`:
  the question is about a file, so a glob is refused. Anything else is
  `invalid_request: paths`. A path need not exist.
- **Rules file.** Read once, bounded, as `rules check` reads it. A missing file is
  `rules_not_found`; one that does not parse is the located `invalid_rules`.
- **Work.** Layer matching is charged to a fixed allowance, as check's file assignment is.
  Its exhaustion is `bounded_work`, never a partial answer.
- **The head.** The answer reads the admitted head once: `indexGeneration` and
  `indexRevision` are its pin, and each path's stored language and file-module role come
  from one keyed lookup. It needs no architecture core and never answers `building`.
  *Amended by [#1569: a nested Cargo workspace is an app](1569-nested-workspace-apps.md#output): it also reads the head's retained `Cargo.toml` files, bounded, to find the nested apps whose scope holds a path.*

## Answer

```text
{rulesForVersion:"rules-for:v1", indexGeneration, indexRevision, rulesFile,
 layerPolicy:{peers, sharedOutbound, unassigned}, denied:[Package], paths:[Governance],
 limitations:[string]}
```

`layerPolicy` is each `[layer_policy]` key's effective value (`allow` or `forbid`).
`denied` is the `[external_policy] deny` list. It is the same for every path, so it is
given once. `paths` answers the asked paths in the order asked. Each `Governance` is:

- `path`, `language` (from the head for an indexed path, else by extension, or null for a
  file Trellis does not index), and `indexed`.
- `role`: `production` or `test`. An indexed path has its stored file-module role, the one
  `$unassigned` reads. A new path follows the test-path convention. A new Rust file that
  is not a test path is `unknown`, because its parent's `#[cfg(test)]` may decide it, and so
  is a path Trellis does not index.
- `layer`: `{name, order, app, apps, production}`, or null for a path in no layer.
- `references`: the `$layers` verdict of a reference from this path into each layer, its
  own included. Rows are grouped as `{status, key, layers}`, ordered by status then key,
  and each group's layers are in name order. `key` is the policy that decides:
  - `same_layer`;
  - `order` (higher to lower conforms, the reverse deviates);
  - `peers` or `shared_outbound` (the `[layer_policy]` value);
  - `shared` (into a shared layer);
  - `may_use` (a use one app declares of another app's layers, #1131);
  - `cross_app` (an undeclared use of another app, which is `unknown`).

  A path in no layer has no rows: every reference from it is unknown under `$layers`.
- `unassigned`: the `[layer_policy] unassigned` value for a path in no layer, else null.
- `access`: each reference access rule (#1266) that applies, in written order, then
  `$non_production` (#1268), as `{rule, as, selects, mode, from, allowed}`. A
  `declare_only_in` rule ([#1269](1269-dependency-declarations.md)) judges Cargo
  declarations, not references, so it is never listed:
  - `as:"source"` lists what the rule selects beyond the path's own layer, with its source
    list and whether the path's layer or a glob allows it (`allowed`). `$non_production`
    does not judge a path in a `production = false` layer, so it has no such row there.
  - `as:"destination"` for a rule that selects the path's own layer; `allowed` is null.
  - `as:"within"` for a `within = "forbid_calls"` rule on the path's layer.

  `reason` is not echoed, as #1266 says.
- `roles`: each role whose `select` can choose declarations of this path, by its `paths`
  and `language`, as `{role, conditional, forEach, targetOf}`. `forEach` lists the
  `[[rules]]` over the role, and `targetOf` those whose constraints name it.
  Its `paths` and `language` are resolved here, so `conditional` is true exactly when `name`,
  `extends` or `implements` also decides. A file
  Trellis does not index has no declarations, so it has no roles.
- `exceptions`: each `[[exceptions]]` entry whose target or destination is this path, as
  `{rule, reason, target:{language, path, sid?}, destination}`.
- `diagnostic`: present only when the path matches equally specific layers. It is the
  located `ambiguity` error a check fails with once such a file exists. The path then has
  no layer, no `references` and no `access` rows.

**Limitations**, stated in every answer:

- The app scope is the apps the rules file names. For any rules file that `rules check`
  accepts, this gives check's verdicts. Whether a named app exists among the checkout's apps
  is left to `rules check`, which reports an unknown app.
- References from test code are reported apart from deviations, and a reference to a file
  or package in no layer is unknown.
- A conditional role also selects by declaration name, `extends` or `implements`, so it
  applies only to the declarations it selects.
- `access` lists reference access rules only. Dependency declaration placement
  (`$declarations` and `declare_only_in`, #1269) depends on Cargo workspace membership,
  which a path cannot show, so it is left to `rules check`.

## CLI

```sh
trellis rules for --format json --workspace /absolute/checkout --path src/web/new.rs --path src/model.rs
```

A read-only daemon operation: repeat `--path`, and `json` is the only format. It prints
`{catchingUp, payload}`, or the located `invalid_rules` as `{catchingUp, error}` and fails.
`rules_not_found` and `invalid_request` fail with no payload. A successful answer exits 0,
whatever its verdicts say.
