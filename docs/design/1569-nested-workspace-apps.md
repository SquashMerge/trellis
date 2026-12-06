# Design: nested Cargo workspaces as separate apps (#1569)

**Status: proposed design, for owner review.** No product code is in this change. The
proposed contract text is in three amendment files, each marked *proposed*:

- [nested workspace roots are proved](../amendments/rules/1569-nested-workspace-roots.md)
  (ruling 1);
- [a nested workspace is an app](../amendments/rules/1569-nested-workspace-apps.md)
  (ruling 2);
- [a nested app's own rules file](../amendments/rules/1569-nested-rules-files.md)
  (ruling 3).

## The owner's rulings (2026-12-06)

Recorded on [#1569](https://github.com/SquashMerge/trellis/issues/1569). They bind this
design.

1. A nested workspace root is proved from its own manifest.
2. Treat a nested workspace as a separate app, the way Trellis already treats the
   TypeScript code versus the Rust code in one checkout. Inside the nested app, references
   resolve normally. Across the boundary between apps, do not resolve code references;
   instead look only for API interactions (for example one app calling another over HTTP),
   the way cross-app interactions are found today. The owner's reason: a nested app might be
   a separate microservice called over HTTP; those interactions must be found, and the
   nested codebase must not be left dark.
3. A nested app may carry its own `.trellis/rules.toml`, which gives it its own layers
   (several, if it declares them); without one it is its own single layer.
4. Trellis's own nested apps should get rules files.

## The problem

Every reference in a nested package that is its own Cargo workspace is `unknown` with the
reason `rust_module_ownership_unproved`. In this repository that is `drivers/rust-analyzer`,
`drivers/pyrefly` and `tools/metrics-oracle`: 576 of the 914 unknown references that
[PR #1577](https://github.com/SquashMerge/trellis/pull/1577) records on Linux. About nine in
ten of them are `std` or dependency paths that a proved crate would classify as external
packages ([#1560](https://github.com/SquashMerge/trellis/issues/1560)).

## Current behaviour

### How the Rust resolver decides ownership

- `Workspace::new` in `src/references/cargo_workspace.rs` builds one model per source set.
  It starts from the checkout's root `Cargo.toml` only (`manifests.get("")`). The members
  are the root package, when the root has `[package]`, and each retained nested manifest
  whose directory `member_dirs` matches against the **root's** `[workspace] members` and
  `exclude`. Nothing else becomes a `Member`, so nothing else gets a `CrateRoot`.
- A nested manifest that is not a member is still parsed, but only for what it takes away:
  its target roots feed `claims` (a file two packages name is `shared` and proves nothing),
  its target directories feed `discovered`, and an absolute target path sets `absolute`.
- `edition` and the `target` closure in `Workspace::new` read inherited values
  (`edition.workspace = true`, `workspace = true` dependencies) from the checkout's root
  manifest only.
- `crate_root` in `src/references/rust.rs` accepts the checkout's `src/lib.rs` and
  `src/main.rs`, or a path `Workspace::crate_root` proves. `mark_roots` binds externs and
  walks `mod` edges only from those roots.
- `RustResolver::resolve` returns `SiteResolution::unknown("rust_module_ownership_unproved")`
  when the site's scope has no root (`self.root(scope).is_none()`). It returns before it
  looks at the path, so a `std::` path in an unproved crate is unknown too, where a proved
  crate reports an external package.
- External packages come from the same model: `RustPackages::new` in
  `src/references/external.rs` walks `Workspace::crate_manifests`, so an unproved nested
  package binds no package either.

The root manifest of this repository has no `[workspace]` table. Each of the three nested
packages has `[package]` and its own `[workspace]` table, so Cargo treats each as a
workspace root, and Trellis proves none of them.

### Where the member rule is recorded

The ratified member rule of [#772](https://github.com/SquashMerge/trellis/issues/772) is in
[`docs/rules.md`, "What a reference means"](../rules.md#what-a-reference-means), in the Rust
bullet, from "Cargo workspace member crates (#772, owner-ratified 2026-11-10) are also
proved roots" to "a path dependency outside the members prove nothing and remain unknown".
Two ratified amendments extend it:

- [#1265](../amendments/rules/1265-cargo-member-packages.md): each proved crate root binds
  its own manifest's packages. Its list of what stays unknown includes "implicit
  path-dependency members and nested packages outside the members".
- [#1271](../amendments/rules/1271-path-reach-sites.md): each Cargo `path` dependency entry
  is a structural `import` site from the member's crate root to the dependency's library
  root, "for a member and for a crate outside the members alike". It binds no name.

`docs/semantic-evidence/contract-v1.md`, `docs/local-topology.md` and the decisions under
`docs/semantic-evidence/decisions/` do not state the member rule. The module comment at the
top of `src/references/cargo_workspace.rs` repeats it.

The sentences an amendment must change:

| Where | Sentence | Change |
| --- | --- | --- |
| `rules.md`, "What a reference means" | "the members are the retained nested `Cargo.toml` directories that the captured root `[workspace] members` literal paths and simple globs match and `exclude` does not, plus the root package" | Holds for each workspace root, not only the checkout's. |
| same | "inherits a root `[workspace.dependencies]` `path` with `workspace = true`" | The root is the member's own workspace root. |
| same | "a path dependency outside the members prove nothing and remain unknown" | Unchanged, and now also says: a path dependency into another workspace binds no name. |
| #1265, "Which crates bind packages" | "implicit path-dependency members and nested packages outside the members" stay unknown | A nested workspace root and its members are proved. Other nested packages still are not. |
| #1265, "Inheritance" | "takes the root manifest's `[workspace.dependencies]` entry" | The member's own workspace root's entry. |
| `rules.md`, "Amendment (#783)" | "A nested Cargo package that is not a workspace member is not detected." | A nested workspace root is detected as an app. |
| `rules.md`, "Implementation notes (#784)", outcome table | "Nested `Cargo.toml` that is not a workspace member: no app; never parsed for identity" | A nested workspace root is an app; other nested non-members are unchanged. |
| `rules.md`, "Amendment (#783)", the detected-apps table | "Two or more: every ordered layer names its app" | Counts the apps the root rules file governs, not nested apps. |
| `rules.md`, "Start with reviewed layers" | "Path assignment uses the most specific matching patterns" | The root file's layer paths stop at a nested app's root. |
| `rules.md`, "One code snapshot, separately identified configuration" | "The one current-file exception is root `.trellis/rules.toml`" | Also each nested app's own file. |

### How apps exist today

Apps are a rules and Architecture concept. Reference resolution does not know about them.

- **Detection.** `candidates` in `src/apps.rs` gives every captured build manifest one
  `Outcome`. A `Cargo.toml` is an app (`cargo_outcome`) only when it is the root manifest or
  a member of the root's `[workspace]` (`Members::from_workspace`), and has a binary target.
  Every other nested `Cargo.toml` is `Outcome::NotApp` without being parsed. Each
  `package.json` outside `node_modules/` is an npm app; `pyproject.toml`, `pom.xml` and
  Gradle build files have their own rules. The contract is
  [`rules.md`, Amendment (#783)](../rules.md#amendment-783-apps-and-per-app-layers) and the
  [implementation notes (#784)](../rules.md#implementation-notes-784).
- **The effective inventory.** `prepare_with_workers` in `src/rules/evaluate.rs` drops each
  manifest that a `display = "hidden"` layer selects (`hidden_layer_paths`, `detect`), then
  `effective_apps` in `src/rules/apps.rs` puts the authored `[apps.<name>]` tables first and
  drops each detected app whose root is at or under an authored root
  ([Amendment (#794)](../rules.md#amendment-794-authored-apps)). Without a rules file,
  `unruled_apps` lists every detected manifest.
- **What defines the boundary.** A layer names its app (`app`, or `apps` on a shared layer).
  `AppScope::layer` gives a layer's apps, and `AppScope::file` gives a file's app: the one
  app of its layer, otherwise the app whose root contains the path most specifically
  (`apps::containing`). A layer's `app` is authoritative; Trellis does not check that its
  paths lie under the app's root.
- **Who computes the assignment.** `EvidenceResponse::app_assignment_at` in
  `src/architecture_read.rs` projects the whole checkout's references and evaluates the
  rules once (`app_part_at`), and the Architecture core keeps the result as its `AppPart`
  (`app_part`, `remember_app_part` in `src/architecture_core.rs`). Since
  [#1566](https://github.com/SquashMerge/trellis/pull/1566) the owner computes it before it
  publishes a core, so a read does not repeat it.
- **TypeScript versus Rust in this repository.** `web/package.json` detects `trellis-web`
  and the root `Cargo.toml` detects `trellis`. `.trellis/rules.toml` gives each its own
  layers (`app = "trellis-web"`, `app = "trellis"`), and each app's `order` numbers are
  compared only inside it. The separation is authored layers over detected manifests.
  Nothing in the resolver separates the two; no TypeScript import names a Rust module.

### What is true today for a reference from one app to another

1. **It resolves or not by the language's own rules, whatever the apps are.** The
   projection in `src/references/` never reads the app inventory. Where a language can
   resolve it, a reference between two apps is an ordinary edge in `trellis_references`.
   Trellis's Herdr mod imports the web app's scripts through `[[specifiers]]` this way.
2. **`$layers` does not judge it.** `layer_verdict` in `src/rules/evaluate.rs` returns
   `unknown` with reason `cross_app` when the two layers share no app (`AppScope::share`),
   unless the source's app declares `may_use` of the destination's app
   ([Amendment (#1131)](../rules.md#amendment-1131-import-specifier-mappings-and-declared-cross-app-use)),
   in which case the pair conforms or deviates. A `cross_app` pair never fails the check.
   It counts under `noApp` (`AppScope::bucket`), and the Architecture summary draws no edge
   for it.
3. **Access rules still judge it.** `$non_production` and `[[access_rules]]` have no order,
   so they are app-independent
   ([#1266](../amendments/rules/1266-access-rules.md),
   [#1268](../amendments/rules/1268-non-production-layers.md)).
4. **HTTP interactions are found separately.** `extract_keeping` in `src/interfaces.rs`
   reads server routes (`src/interfaces/routes.rs` and the `*_routes.rs` files) and client
   calls (`src/interfaces/calls.rs`, `rust_calls.rs`, `python_calls.rs`, `java_calls.rs`)
   from parsed source. It "knows nothing about apps". It matches each call to at most one
   route by method and path template. `interfaces::project` then groups the matches by
   `(client app, server app)` with `AppScope::file`, keeping only pairs whose two apps
   differ. That is the `interfaces[]` list of the Architecture summary. `trellis_endpoints`
   (`interfaces::endpoints`) lists routes and their call sites and takes an `app` filter.
   Extraction runs when detected and authored apps number two or more, or a resource rule
   needs it (`interfaces_extracted` in `src/architecture_core.rs`). The contract is
   [`architecture-view.md`, "Apps and HTTP interfaces"](../architecture-view.md#apps-and-http-interfaces-data-and-extraction-784-788).

So "the way Trellis already treats the TypeScript code versus the Rust code" is: per-app
layers, no `$layers` verdict between apps, and HTTP matches between apps as interface
evidence. Code references between those two apps do not resolve because the languages
cannot name each other, not because a rule stops them.

For a nested Cargo workspace today, none of this applies: its manifest detects no app, its
files belong to whatever layer the root file's patterns give them (here the hidden `tooling`
layer, through `drivers/**` and `tools/metrics-oracle/**`), and its Rust references are all
unknown. Its routes and plain client calls are still extracted, but a Rust client call is a
resource-rule site only when its crate is proved
([#1274](../amendments/architecture-view/1274-rust-http-clients.md)), so that is dark too.

### How rules are loaded today

- `load` in `src/rules/parse.rs` reads one file, `RULES_PATH` (`.trellis/rules.toml` at the
  checkout root, `src/rules.rs`), live and bounded, through `SourceDir`. It is not part of
  the code snapshot. Its descriptor is
  `{path:".trellis/rules.toml", source:"checkout-config", contentHash}`
  ([`rules.md`, "One code snapshot, separately identified configuration"](../rules.md#one-code-snapshot-separately-identified-configuration)).
- A `RuleError` always carries `path: RULES_PATH`. The MCP output schemas pin both paths:
  `ConfigDescriptor.path` and `RuleDiagnostic.path` are `{"const":".trellis/rules.toml"}`
  (`src/mcp/architecture.rs`, `src/mcp/rules_for_entry.json`,
  `src/mcp/rules_diff_entry.json`).
- `LayerMatcher::select` in `src/rules/apps.rs` assigns a file to the layer with the most
  specific matching pattern, over every layer of the one file. A nested directory has no
  special standing: `drivers/**` in the root file assigns every file under `drivers/`.
- A file no layer selects is listed in `unassigned`; with `[layer_policy] unassigned =
  "forbid"` it is a deviating `$unassigned` instance
  ([#1267](../amendments/rules/1267-unassigned-forbid.md)). The ratchet's `unlayeredFiles`
  counts the same list (`tools/rules-ratchet.py`, `summarize`).
- `rules_edit.rs` writes only the root file. `trellis_rules_for` (`src/rules/rules_for.rs`)
  reads the root file and the head; it builds no Architecture core.

## The proposed model

**Proof (ruling 1).**

1. A *workspace root* is the checkout's root `Cargo.toml`, as today, or a retained nested
   `Cargo.toml` that has a `[workspace]` table. A manifest with that table is a workspace
   root to Cargo wherever it sits, so the manifest alone proves it. No rules file is
   consulted.
2. Each workspace root gets the #772 and #1265 model unchanged, with its own directory as
   the base: its package when it has `[package]`, its `members` and `exclude` matched
   against the retained manifests below it, and its `[workspace.dependencies]` and
   `[workspace.package]` for what its members inherit. A manifest belongs to the nearest
   workspace root above it that claims it. A nested root is never a member of another
   workspace.
3. What proves nothing is unchanged and still decided across the whole source set: one
   root file that two retained packages name, a target directory another package discovers
   in, an absolute target path, a duplicate package name within one workspace.

**Boundary (ruling 2).**

4. No name binds across a workspace boundary. A `path` dependency whose directory belongs
   to another workspace binds nothing, as "a path dependency outside the members" does
   today, so paths through it stay unknown. Cargo itself has no other way to name a crate
   of another workspace. The #1271 structural site for the declared dependency is unchanged
   (see open question 1).
5. A nested workspace root is a detected app of kind `cargo`: one app for the whole nested
   workspace, with the root manifest's directory as its root and `package.name` as its name
   (the directory path for a virtual root). It joins the inventory like any detected app, so
   `trellis_workspace_describe`, the per-app counts, the app filter and the Architecture
   view list it with no further change.
6. HTTP interactions across the boundary are found as they are between any two apps: the
   extraction does not change, and `interfaces::project` already groups by the app whose
   root contains each end. A nested app in the inventory is enough. A reference in another
   language that does resolve across the boundary (a relative JavaScript import, say) is
   `unknown` with `cross_app` under `$layers`, as between any two apps.
7. The two existing ways to say "this is not an app" keep working and are how the root
   file absorbs a nested workspace: a hidden layer that selects its manifest (#783), or an
   authored app whose root is at or above it (#794). An absorbed nested workspace is plain
   files of the root file's layers. Its proof (1 to 3) does not depend on this.

**Rules (ruling 3).**

8. A nested app's root is a boundary for layer assignment. The root file's layer `paths`
   never assign a file under it, and the root file cannot name a nested app in `app`,
   `apps` or `may_use`. Nested apps do not count toward the root file's "two or more apps,
   so every ordered layer names its app" rule, so a single-app checkout's rules file stays
   valid when a nested workspace appears.
9. Without its own rules file, a nested app is one ordered layer that holds every file
   under its root. With `<root>/.trellis/rules.toml`, that file declares the app's layers:
   `version` and `[layers.<name>]` only, with `paths` relative to the nested root, in an
   order space of its own. A file under the root that none of them selects is unassigned,
   as in any rules file.
10. Nested layers are reported beside the root file's as `<root>:<name>` (the single
    implicit layer is `<root>`), in the same `sourceLayer`, `destinationLayer` and layer
    inventory fields. The root file's checkout-wide policy that does not go through a layer
    (`[layer_policy]`, `[external_policy]`, `test_features`, path-glob sources, exceptions by
    file pair) applies to nested files as to any file.

### What the output looks like

For this repository after all four slices, `trellis rules check` and `trellis_rules_check`:

```text
apps: [
  {name:"trellis-herdr-mod", source:"override", manifest:null, counts},
  {name:"trellis", source:"manifest", manifest:"Cargo.toml", counts},
  {name:"trellis-pyrefly-driver", source:"manifest", manifest:"drivers/pyrefly/Cargo.toml", counts},
  {name:"trellis-rust-analyzer-driver", source:"manifest", manifest:"drivers/rust-analyzer/Cargo.toml", counts},
  {name:"trellis-metrics-oracle", source:"manifest", manifest:"tools/metrics-oracle/Cargo.toml", counts},
  {name:"trellis-web", source:"manifest", manifest:"web/package.json", counts}
]
```

An instance inside a nested app has `sourceLayer: "drivers/pyrefly:stream"` and
`destinationLayer: "drivers/pyrefly:driver"` and is counted under that app. Its verdict
comes from the nested app's own order. `trellis_rules_explain` filters the same instances,
so it shows the same names. `trellis_rules_for` on `drivers/pyrefly/src/stream.rs` answers
with `layer: {name:"drivers/pyrefly:stream", order, app:"trellis-pyrefly-driver", ...}` and a
`references` table over that app's layers only; every root-file layer is `cross_app`.

### MCP schemas, `toolVersion` and the catalog budget

- Slices 1 and 2 change no schema: the app entries, layer names and reasons are existing
  fields with new values. `toolVersion` does not move.
- Slice 3 needs one schema change. A located error in a nested file must name that file,
  but `RuleDiagnostic.path` is `{"const":".trellis/rules.toml"}`. It becomes a bounded
  string. `ConfigDescriptor` keeps its shape and its `path`; its `contentHash` covers the
  root file and every nested file read, so `rulesHash` still identifies the rules a result
  was computed under. The catalog text changes, so `toolVersion` rises by one, with an
  amendment to the MCP contract written by the builder from the measured catalog.
- Bytes: the `tools/list` frame must stay under `CATALOG_BYTES` minus the 8,192-byte
  `HEADROOM` (`src/mcp/catalog.rs`). Replacing a 31-byte `const` with a `$ref` to an
  existing definition, in each schema that carries `RuleDiagnostic`, should not grow the
  catalog. No new field is proposed: which nested files were read is visible from the app
  inventory and the hash. The builder measures before and after and reports both.

### Effect on the ratchet for this repository

- **Slice 1** is the one that moves the count. The 576 unknown references of the three
  nested workspaces are judged: paths into `std` and declared registry packages become
  external packages and leave the population, and `mod` paths resolve inside each crate.
  The files are still in the hidden `tooling` layer, so first-party pairs are same-layer
  and conform. What stays unknown is what stays unknown in any proved crate
  (`rust_export_name_set_unknown`, macros), plus every path through the Pyrefly driver's
  five `path` dependencies on `vendor/`, which is not in the repository. The record
  (`docs/refactoring/0.2.x/rules-ratchet.json`) is rewritten from a Linux measurement at
  that slice's merge, and the measured number replaces the estimate of 330 to 350.
- **Slices 2 and 3** change nothing here while the root file's `tooling` layer still
  selects the three manifests (rule 7).
- **Slice 4** moves the three directories from `tooling` to their own apps and files.
  `unlayeredFiles` must stay 0, so each nested file needs a layer. The pairs inside a
  driver now have a direction, so a deviation is possible where there was none; the slice
  reviews the layers against the measured pairs before it records them.
- The four `tests/fixtures/**` manifests and `tools/synthetic-cohorts/test/composition/Cargo.toml`
  that have `[workspace]` tables are in hidden layers. They are proved by slice 1 and stay
  absorbed, never apps.

## Alternatives considered

- **Proof only, no app** (the issue's first proposal). Smallest, and it fixes the count,
  but rulings 2 to 4 ask for more: the nested code would stay inside the outer app's layers.
- **Author the split in the root file** with the existing `[apps.<name>] roots = [...]` and
  `app = "..."` layers (#794). It needs no new rules mechanism and stays available (rule 7),
  but it is not what ruling 3 asks: the nested app carries nothing, and without authored
  text it is not separated at all.
- **Evaluate each nested app as its own checkout** and merge the payloads. The isolation is
  stricter, but one result then has several rules descriptors, the counts and paging need a
  merge rule, and every reader of the payload changes. The single evaluation over one
  effective layer set gives the same verdicts with no wire change.
- **Resolve a path dependency across the boundary as in-repo modules**, as members of one
  workspace resolve today. It contradicts ruling 2's wording; it is open question 1.

## Staged implementation plan

Each slice is one PR, mergeable alone, in this order.

### Slice 1: the resolver proves nested workspace roots

Amendment: [nested workspace roots](../amendments/rules/1569-nested-workspace-roots.md).

- `src/references/cargo_workspace.rs`: `Workspace::new` finds every workspace root of a
  source set and builds the member model per root, with the root's directory as the base
  for `member_dirs`, `edition`, the `target` closure and `inherited`. `claims`, `discovered`
  and `absolute` stay per source set. `CrateManifest.inherited` is the member's own root's
  table.
- `src/references/external.rs`: `Captured::member` gives the inherited `ManifestEvidence`
  row the member's own workspace root manifest path.
- No change to `src/references/rust.rs`, the apps, the rules or any payload shape.

Acceptance and tests (unit tests beside the existing ones in `cargo_workspace.rs`, and
projection tests in `src/references/classification_tests.rs`):

- A nested manifest with `[package]` and `[workspace]` proves its `src/main.rs` and
  `src/lib.rs`; a `use std::...` in it is an external package, `mod a; use a::X;` resolves
  to the nested file, and no site there has `rust_module_ownership_unproved`.
- A nested virtual root (`[workspace] members = ["crates/*"]`, no `[package]`) proves its
  members; a member-to-member path dependency resolves; `edition.workspace = true` and a
  `workspace = true` dependency read the nested root's tables, not the checkout's.
- A nested manifest with no `[workspace]` table that no root claims is unproved, as before.
- A nested root that an enclosing root's `members` also match, and a nested root with
  `package.workspace`, prove nothing for that manifest; the enclosing workspace is
  unaffected.
- A path dependency from the outer package into the nested workspace, and one from the
  nested package out, each bind no name (the path is unknown), and each still has its #1271
  structural site.
- Two workspaces that each have a package of one name are both proved.
- A malformed nested root manifest proves nothing and fails nothing.
- The ratchet record is rewritten from the Linux measurement, with the before and after
  figures in the PR.

### Slice 2: a nested workspace is an app

Amendment: [nested workspace apps](../amendments/rules/1569-nested-workspace-apps.md).

- `src/apps.rs`: `candidates` parses a nested `Cargo.toml` that is not a root member and
  gives a workspace root `Outcome::App`; the members of a nested workspace are
  `Outcome::NotApp`. `App` gains a private mark for a nested app.
- `src/rules/apps.rs`: `AppScope::layer` and `validate_layer_apps` count only the root
  file's apps for the "exactly one" and "two or more" rows, and refuse a nested app's name
  in `app`, `apps` and `may_use`; `LayerMatcher::select` (through its callers) gives a file
  under a nested app's root the app's implicit layer and never a root-file layer.
- `src/rules/evaluate.rs`, `src/rules/rules_for.rs`: the implicit layer in the layer
  inventory and in `rules for`, which finds a path's nested app from the retained
  `Cargo.toml` manifests of the path's ancestor directories, by keyed lookups.
- No schema change.

Acceptance and tests (`src/apps.rs` tests, `src/rules/app_scope_tests.rs`,
`src/architecture_read_apps_tests.rs`, one MCP test):

- A checkout with a root Cargo app and a nested workspace lists two apps; the nested
  app's files are in the layer `<root>`, counted under that app; a rules file with no `app`
  key stays valid.
- A root-file pattern that matches into the nested root assigns nothing there, and
  `unassignedFileCount` does not count the nested files.
- A hidden layer that selects the nested manifest, and an authored app at its root, each
  leave no nested app; the files are assigned by the root file as before.
- A root-file layer with `app = "<nested app>"` is a located `reference` error.
- An axum route in the nested app and a `reqwest` call to it in the outer app appear as
  one `interfaces[]` pair (client outer, server nested) and in `trellis_endpoints` with the
  `app` filter; with slice 1, the call is a resource-rule site.
- A nested workspace inside a nested workspace is two apps, and a file belongs to the
  inner one.

### Slice 3: a nested app's own rules file

Amendment: [nested rules files](../amendments/rules/1569-nested-rules-files.md), and an
MCP contract amendment for the diagnostic path and `toolVersion`, written with the measured
catalog.

- `src/rules/parse.rs`: after the root file and the inventory, read
  `<root>/.trellis/rules.toml` for each nested app through the same bounded `SourceDir`
  read; parse the nested subset; qualify layer names and prefix patterns; fold the bytes
  into `content_hash`. `RuleError.path` carries the file the error is in.
- `src/rules/apps.rs`, `evaluate.rs`, `rules_for.rs`: declared nested layers replace the
  implicit layer; a nested file that selects nothing leaves a file unassigned.
- `src/rules_edit.rs`: an edit whose target is under a nested app's root is refused with a
  typed error; nested files are edited by hand for now.
- `src/mcp/`: `RuleDiagnostic.path` becomes a bounded string; `toolVersion` rises by one.

Acceptance and tests (`src/rules/` unit tests, one CLI and one MCP test):

- Two nested layers with orders 1 and 2: a downward pair conforms, an upward pair
  deviates and fails the check, both named `<root>:<name>` and counted under the nested app.
- A nested pattern is relative to the nested root; a pattern with `..` or a leading `/` is
  a located error whose `path` is the nested file.
- A key other than `version` and `layers`, and `app` or `apps` on a nested layer, are
  located `schema` errors in the nested file.
- A nested file under an absorbed workspace (rule 7) is not read, and the check says so
  in `limitations`.
- Editing only a nested file changes `rulesHash`, and a kept Architecture core of the old
  hash is not reused.
- More than the bound of nested files, or bytes over the configuration bound, is a located
  `too_large`.
- The `tools/list` frame stays under the budget; the PR reports the bytes before and after.

### Slice 4: Trellis's own nested apps (ruling 4)

- `.trellis/rules.toml`: remove `drivers/**` and `tools/metrics-oracle/**` from `tooling`.
- Add `drivers/rust-analyzer/.trellis/rules.toml`, `drivers/pyrefly/.trellis/rules.toml` and
  `tools/metrics-oracle/.trellis/rules.toml`, each with layers by import direction, drafted
  from the measured pairs and reviewed. `tools/metrics-oracle` is one Rust file and one
  script, so its file declares one layer.
- Rewrite the ratchet record from a Linux measurement; `unlayeredFiles` stays 0.

Acceptance: `trellis rules check` on this repository lists the three apps with their own
layers, has no unassigned file and no new unexcepted deviation, and `trellis_endpoints`
still answers. Checked by the existing `rules` and `ratchet` lanes; no new test.

## Out of scope

- A nested package with no `[workspace]` table that no workspace claims (open question 3).
- Implicit path-dependency members, custom target roots and `build.rs` crate roots: all as
  #1265 leaves them.
- Semantic evidence for nested workspaces. The rust-analyzer producer runs on the root
  workspace only, so a nested app's references are native-only.
- Nested rules files for apps of other kinds (a nested `package.json` or `pyproject.toml`
  app). They keep today's behaviour: layers in the root file, named by `app`.
- Keys other than `version` and `layers` in a nested file: exceptions, declaration rules,
  access rules, external selectors and policy, wrappers, `test_features`, `[[specifiers]]`
  and `[apps]`.
- Rules edits, the proposal prompt and the browser for nested files.
- Any defense against a hostile nested rules file beyond the existing bounded, symlink-safe
  configuration read. The file is same-user checkout configuration, like the root file
  (T00).

## Open questions for the owner

Only what the four rulings do not answer. Each has a recommendation, and the amendments are
written to the recommendations.

1. **A Cargo `path` dependency between the outer package and a nested workspace.** Cargo
   accepts it in both directions (checked with `cargo metadata` on Cargo 1.98.1), so the
   issue's "they cannot be Cargo dependencies of each other" holds for this repository only.
   Ruling 2 says not to resolve code references across the boundary but does not name a
   declared dependency. The choices: (a) bind no name, and keep the #1271 structural site as
   the record of the declared dependency, `unknown` with `cross_app`; (b) bind the name to an
   external package, as a registry crate is, which amends #1265's "path dependencies are
   in-repo crates, never external packages"; (c) resolve into the other app's modules with
   `cross_app`, as two members of one workspace that are both apps do today.
   **Recommendation: (a).** It adds no mechanism, it is ruling 2 read literally, and the
   dependency stays visible and can be judged with `may_use` later. Its cost is that every
   use of such a crate is an unknown reference.
2. **One app per nested workspace, or one per binary package in it; and is a library-only
   nested workspace an app?** In the root workspace each member with a binary is an app and
   a library-only member is none. **Recommendation: one app per nested workspace, with or
   without a binary.** The ruling's unit is the workspace, the rules file sits at its root,
   and a nested library with no app would fall back into the outer app.
3. **A nested package with no `[workspace]` table.** When no manifest above it has a
   `[workspace]` table, Cargo treats it as its own workspace root too. Ten fixture
   manifests in this repository are like that. Ruling 1 says "nested workspace root".
   **Recommendation: not in this change.** The proof depends on the absence of a table in
   every manifest above, which is a different proof from "its own manifest", and nothing
   measured needs it. File it separately if wanted.
4. **May the root file absorb a nested workspace?** Rule 7 keeps the hidden-layer rule
   (#783) and authored-app shadowing (#794), so a root file can keep a nested workspace as
   plain files of its own layers. Without that, every fixture crate with a `[workspace]`
   table becomes an app. **Recommendation: yes, keep both.** The consequence for ruling 4 is
   that slice 4 must take the three directories out of the hidden `tooling` layer.
5. **What a nested rules file may hold, and whether the root file's checkout-wide policy
   reaches into a nested app.** **Recommendation: layers only, and yes.** Ruling 3 names
   layers. `[external_policy]`, `[layer_policy]` and access rules by package or path glob
   keep applying to nested files because they do not go through a layer. One consequence: an
   external package that the root file assigns to an ordered layer is `cross_app` from a
   nested source. A nested `external` selector can follow if that matters in practice.
6. **How nested layers are named in results.** **Recommendation: `<root>:<name>`, and
   `<root>` for the implicit layer**, for example `drivers/pyrefly:stream`. The root is
   unique where an app name need not be, and it needs no new field. A root-file layer with
   exactly that name is a located error.
