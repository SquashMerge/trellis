# Amendment (#1569): a nested Cargo workspace is an app

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569)
- **Owner ruling:** treat a nested workspace as a separate app, the way Trellis already treats the TypeScript code versus the Rust code in one checkout: inside it references resolve normally, and across the boundary code references are not resolved, only API interactions such as HTTP calls are looked for, as between apps today; without a rules file of its own it is its own single layer (owner ruling 2026-12-06, items 2 and 3; recorded on [#1569](https://github.com/SquashMerge/trellis/issues/1569))
- **Date:** 2026-12-06
- **Ratification:** proposed, for the owner's review with the [design note](../../design/1569-nested-workspace-apps.md), whose open questions 1, 2, 4 and 6 this text answers as recommended; not built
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

It is an app with or without a binary target. Its members detect no app of their own. A
nested workspace inside another is its own nested app, and a file belongs to the innermost.
A nested `Cargo.toml` that is neither a member of the root workspace nor a workspace root
detects no app, as before. A nested root manifest that is not valid TOML is unread. The
new outcome-table rows:

| Manifest | Outcome |
| --- | --- |
| Nested `Cargo.toml` with a `[workspace]` table, not a member of a workspace above it | app (`cargo`), a nested app |
| `Cargo.toml` that a nested workspace root's `members` match | no app; it belongs to the nested app |
| Any other nested `Cargo.toml` that is not a workspace member | no app |

**Absorbing a nested workspace.** The two existing rules that remove a detected app apply
to a nested app unchanged, and they are how a root rules file keeps a nested workspace as
plain files of its own layers:

- a manifest that a `display = "hidden"` layer selects detects no app (#783), which keeps
  fixture crates with a `[workspace]` table from becoming apps;
- an authored app whose root is at or above the nested root shadows it (#794).

Proof of the nested workspace's crate roots does not depend on either.

**The boundary.** A nested app's root bounds layer assignment:

- No layer of the root rules file assigns a file under a nested app's root, whatever its
  `paths` match. This narrows "Path assignment uses the most specific matching patterns"
  to the files outside every nested app.
- Every indexed file under the root, outside any deeper nested app, is in the nested app's
  one implicit layer: ordered, visible, `production` unset, named by the root's
  checkout-relative path (`drivers/pyrefly`). So those files are assigned: they are not in
  `unassigned`, and `[layer_policy] unassigned = "forbid"` does not reach them.
  [A rules file of the nested app's own](1569-nested-rules-files.md) replaces the implicit
  layer.
- The root rules file cannot name a nested app. Its name in a layer's `app` or `apps`, or
  in `may_use`, is a located `invalid_rules` `reference` error that says the app has its
  own layers. A root-file layer named exactly as a nested layer is a located `ambiguity`
  error.
- The table of zero, one, or two or more apps in #783 counts the apps that are not nested
  apps. A checkout with one such app and any number of nested apps keeps the "exactly one"
  row: `app` stays optional and an omitted `app` means that app. A root-file shared layer
  that omits `apps` serves every app, nested apps included.

**References across the boundary.** Trellis resolves no Rust path across a workspace
boundary ([proof amendment](1569-nested-workspace-roots.md)). Any reference that does
resolve between a nested app and another app, such as a relative import in another
language or a #1271 path-dependency site, is a pair between layers that share no app:
`unknown` with reason `cross_app` under `$layers`, counted under `noApp`, as #783 ruling 4
says of any two apps. Access rules judge it as they judge any pair.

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
