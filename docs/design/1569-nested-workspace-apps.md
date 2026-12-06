# Design: nested Cargo workspaces as separate apps (#1569)

**Status: proposed design, revised to the owner's answers of 2026-12-06.** No product code
is in this change. The proposed contract text is in three amendment files, each marked
*proposed*:

- [nested workspace roots are proved, and a declared dependency binds across workspaces](../amendments/rules/1569-nested-workspace-roots.md);
- [a nested workspace is an app](../amendments/rules/1569-nested-workspace-apps.md);
- [a nested app's own rules file](../amendments/rules/1569-nested-rules-files.md).

## The owner's rulings (2026-12-06)

**The four rulings**, recorded in
[this comment on #1569](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7458955068):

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

**The answers to this note's six open questions**, recorded in
[this comment on #1569](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7459462392).
They refine the rulings above; answer 1 replaces the reading of ruling 2 that the first
draft of this note took.

1. Cross-boundary code references: code references CAN resolve across the boundary when the
   outer workspace, or any sibling workspace, declares a dependency on the other. The
   earlier "API calls only" ruling was not meant to forbid that. It meant: when no
   dependency is declared (as in Trellis itself), there are no direct code references to
   resolve, and Trellis must still find API interactions (e.g. HTTP) between the apps. So:
   declared dependency → resolve the references (and judge them under the rules as a
   reference between two apps); no declared dependency → no code resolution across, API
   interactions still found.
2. One app per nested workspace, unless its own rules.toml defines multiple apps; then
   those.
3. A nested package with no `[workspace]` table: left out of this change.
4. The root rules file may absorb a nested workspace (hidden layer or authored app), as
   recommended.
5. A nested rules file may contain whatever a rules.toml can contain: layers, apps,
   policies, exceptions, everything. Not layers only.
6. Naming `<root>:<name>` and `<root>` for the implicit layer: accepted.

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

The sentences the amendments change:

| Where | Sentence | Change |
| --- | --- | --- |
| `rules.md`, "What a reference means" | "the members are the retained nested `Cargo.toml` directories that the captured root `[workspace] members` literal paths and simple globs match and `exclude` does not, plus the root package" | Holds for each workspace root, not only the checkout's. |
| same | "inherits a root `[workspace.dependencies]` `path` with `workspace = true`" | The root is the declaring member's own workspace root. |
| same | "names another member's library root when a `[dependencies]` or `[dev-dependencies]` entry ... has a `path` ... that is that member's directory" | Also a proved package of another workspace. |
| same | "a path dependency outside the members prove nothing and remain unknown" | Only a path dependency on a directory with no proved package. |
| #1265, "Which crates bind packages" | "implicit path-dependency members and nested packages outside the members" stay unknown | A nested workspace root and its members are proved. Other nested packages still are not. |
| #1265, "Inheritance" | "takes the root manifest's `[workspace.dependencies]` entry" | The declaring member's own workspace root's entry. |
| `rules.md`, "Amendment (#783)" | "A nested Cargo package that is not a workspace member is not detected." | A nested workspace root is detected as an app. |
| `rules.md`, "Implementation notes (#784)", outcome table | "Nested `Cargo.toml` that is not a workspace member: no app; never parsed for identity" | A nested workspace root is an app; other nested non-members are unchanged. |
| `rules.md`, "Amendment (#783)", the detected-apps table | "Two or more: every ordered layer names its app" | Counts the apps of the rules file's own scope. |
| `rules.md`, "Start with reviewed layers" | "Path assignment uses the most specific matching patterns" | A file's layer paths stop at a nested app's root. |
| `rules.md`, "One code snapshot, separately identified configuration" | "The one current-file exception is root `.trellis/rules.toml`" | Also each nested app's own file. |
| `rules.md`, "Roles and constraints" | "The closed top-level keys are ..." | The same keys in a nested file, each scoped to its root. |
| `rules.md`, "Amendment (#988)" | "The key applies to the whole checkout, not to one app" | It applies to the declaring file's scope. |
| `rules.md`, "Amendment (#1131)" | `may_use` lists "layer names of that app" | Another file's apps and layers are named by their reported names. |
| #1267, "Scope" | "Layer assignment is checkout-wide" | Each file assigns the files of its own scope. |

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

Terms used below. The **root file** is the checkout's `.trellis/rules.toml`. A **nested
app** is a nested Cargo workspace that the file above it has not absorbed. A **nested file**
is `<root>/.trellis/rules.toml` at a nested app's root. A file's **scope** is the set of
indexed files it governs. A **reported name** is how a layer, authored app or rule ID of a
nested file appears in results and in another file: `<root>:<name>`.

### Proof and resolution (ruling 1, answers 1 and 3)

1. **Workspace roots.** A workspace root is the checkout's root `Cargo.toml`, as today, or
   a retained nested `Cargo.toml` that has a `[workspace]` table. Cargo treats a manifest
   with that table as a workspace root wherever it sits, so the manifest alone proves it.
   No rules file is consulted. A nested package with no `[workspace]` table is not a root
   (answer 3).
2. **Each root has the #772 and #1265 model**, with its own directory as the base: its
   package when it has `[package]`, its `members` and `exclude` matched against the
   retained manifests below it, and its `[workspace.dependencies]` and `[workspace.package]`
   for what its members inherit. A manifest is a member of the nearest root above it that
   claims it. A nested root is a member of no other workspace. What proves nothing is
   unchanged and still decided over the whole source set: a root file two packages name, a
   target directory another package discovers in, an absolute target path.
3. **A declared dependency binds across workspaces.** A `path` dependency binds its name
   to the target's library root when the target directory holds a proved package of *any*
   workspace of the source set, not only the declaring member's own. Cargo accepts such a
   dependency in both directions between an outer package and a nested workspace (checked
   with `cargo metadata`, Cargo 1.98.1). The rule is #772's member binding with the "same
   workspace" condition removed, and nothing else changes:

   | Question | Answer |
   | --- | --- |
   | What is proved | Two manifests: the entry in the declaring package's own manifest, and the target directory's own manifest, which its own workspace's model must prove (a root package or a member, with a library root it owns alone). |
   | Which tables | `[dependencies]` and `[dev-dependencies]`, also under `[target.*]`, as #1265. Build tables bind nothing in lib and bin sources. |
   | The bound name | The entry's key when it has `package = "..."`, otherwise the target's crate name (`[lib] name`, else its package name with `-` as `_`), from the target's manifest. |
   | The package check | The entry's `package`, or its key, must be the target manifest's `package.name`. |
   | `workspace = true` | Inherits from the **declaring** member's own workspace root's `[workspace.dependencies]`, with that entry's `path` and `package`. The target's workspace tables are never read for the binding. |
   | Features, `optional`, target `cfg` | Not read on either side, as today: they do not prove activation and do not stop the binding. |
   | Editions | Each side's own. Paths in the declaring crate are read under its edition proof, and paths inside the target under the target's. |
   | Visibility | Only `pub` items are visible through the name, as for a member. |
   | The #1271 structural site | Unchanged. It was already reported for a dependency outside the members. |

4. **A dependency whose target is not proved binds nothing.** That covers a target
   directory with no retained manifest (the Pyrefly driver's `vendor/` crates), a manifest
   that does not parse, a nested package with no `[workspace]` table that no root claims,
   a package whose library root is not owned alone, and a workspace whose own proof fails.
   The name is then bound but unproved, so a path through it is unknown, as "a path
   dependency outside the members" is today. It is never read as an external package, and
   one name bound to two identities is still `rust_dependency_conflict`.
5. **No declared dependency, no code resolution across.** Nothing else binds a name across
   a workspace boundary. Cargo offers no other way to name a crate of another workspace.

Resolution stays blind to apps and rules: 1 to 5 hold whether or not the nested workspace
is an app.

### Apps and the boundary (ruling 2, answers 2 and 4)

6. **A nested workspace root detects one app** of kind `cargo` for its whole workspace,
   with its directory as root and `package.name` as name (the directory for a virtual
   root), with or without a binary. Inside it, no other manifest detects an app: its
   members do not, and a `package.json` under it does not. It is split only by `[apps]`
   tables in its own rules file (answer 2).
7. **The file above may absorb it** (answer 4): a hidden layer of that file selects its
   manifest (#783), or an authored app of that file has a root at or above it (#794). An
   absorbed nested workspace is plain files of that file's scope, and its own rules file is
   not read. Proof and resolution do not depend on this.
8. **Scopes.** Every indexed file is governed by exactly one rules file: that of the
   innermost nested app whose root contains it, else the root file. A nested app with no
   file of its own is one implicit ordered layer, `<root>`, and nothing else.
9. **A reference between two apps** is judged as between any two apps today. Under
   `$layers` it is `unknown` with `cross_app`, unless the source's app declares `may_use`
   of the destination's app, when it conforms or deviates (#1131). An access rule that
   protects the destination layer judges it. This holds for a reference resolved through a
   declared dependency (3) and for one another language resolves.
10. **API interactions** need no extraction change. A nested app is in the inventory, so
    `interfaces::project` pairs it with other apps and `trellis_endpoints` takes it as
    `app`.

### A nested rules file (ruling 3, answers 5 and 6)

11. **A nested file is a complete rules file for its scope.** It takes every key the root
    file takes. Every path and glob in it is relative to its root and cannot leave it.
    Every name in it is local. What it declares assigns, selects and judges the files of
    its scope. Nothing is inherited from the root file: a nested scope has its own
    `[layer_policy]` and `[external_policy]`, or the defaults.
12. **Two things cross scopes, and only these.** A rule that protects a layer (an access
    rule with a `{layer}` selector, and `$non_production`) judges every source in the
    checkout that reaches that layer. And `may_use` names another file's apps and layers
    by their reported names.

Section by section, for a rules file `F` with root `R` (the root file has `R = .`):

| Key | In `F` |
| --- | --- |
| `version` | Required, `1`. |
| `[layers.<name>]` `paths` | Relative to `R`. They assign files of `F`'s scope only: never a file of a nested app below `R`, whatever they match. Most-specific matching and ambiguity are decided among `F`'s layers. Reported as `<R>:<name>`. |
| layer `order`, `shared`, `display`, `production` | As today, among `F`'s layers. |
| layer `app`, `apps` | Name the apps of `F`'s scope. The #783 table of zero, one, or two or more apps counts those apps only. A shared layer that omits `apps` serves every app of the scope. |
| layer `external` | Assigns an external package to a layer of `F` for edges whose source is in `F`'s scope. |
| `[layer_policy]` | `peers` and `shared_outbound` apply between `F`'s layers. `unassigned = "forbid"` makes each unassigned production file of `F`'s scope a `$unassigned` instance. |
| `[external_policy] deny` | Judges external edges whose source is in `F`'s scope. With `declarations = true`, judges the Cargo declarations of the packages whose manifest is in the scope. |
| `[apps.<name>]` `roots` | Relative to `R`; `.` is `R`. An authored app shadows the scope's detected app at or under its roots (#794), and absorbs a deeper nested workspace there (7). Reported as `<R>:<name>`. |
| `[apps.<name>]` `may_use` | Declares what an app of `F`'s scope may use. The app key and each layer are looked up among `F`'s own names first, then among every reported name in the checkout. A root-file name is reported bare, so a nested file names the root app as `trellis` and a root layer as `shared`; the root file names a nested layer as `drivers/pyrefly:stream`. |
| `[roles.<name>]`, `[[rules]]` | Roles select declarations in files of `F`'s scope; `select.paths` are relative to `R`. A rule's instances are those declarations. IDs are reported as `<R>:<id>`. |
| `[[access_rules]]` selecting `{layer}` | The layer is one of `F`'s. Every observed edge into it is an instance, from any scope (12). A source in another scope is in none of `F`'s layers; `allow_only_from` and `forbid_from` globs are relative to `R`, so the root file's can match a nested source and a nested file's cannot match outside `R`. |
| `[[access_rules]]` selecting a package, npm scope or endpoint | Judges edges and client calls whose source is in `F`'s scope. |
| access `within`, `declare_only_in` | The layer's own files; the Cargo declarations of the packages whose manifest is in the scope. |
| `production = false`, `$non_production` | The layer is one of `F`'s. No production source anywhere in the checkout may reach it (12). A source in a `production = false` layer of any file is exempt. |
| `[[centralize]]` | Counts the owners among client calls in `F`'s scope. An endpoint with one owner in each of two scopes is not a deviation of either. |
| `[[exceptions]]` | Paths relative to `R`. The target must be a file of `F`'s scope. A rule ID is one of `F`'s, or `$layers`. |
| `[interfaces] wrappers` | Shape client calls in files of `F`'s scope; `root` is relative to `R` and `app` is an app of the scope. |
| `test_features` | The Cargo features that gate test code for reference sites in files of `F`'s scope. A nested workspace has its own features, so this is per file by nature. |
| `[[specifiers]]` | Map import specifiers for importing files of `F`'s scope; `dir` and `exact` targets are relative to `R`. |

**Precedence.** A source file's layer, policy, roles, wrappers, features and exceptions
come from the one file that governs it, so two files never set the same thing for it. The
only rules of another file that can judge a pair are that file's layer-protecting rules
(12). They add their own instances beside the source file's `$layers` instance, as
`$layers` and `$external` can both report one edge today; neither overrides the other.
When the file above absorbs a nested workspace, that file wins: the nested file is not
read, and the check says so in `limitations`.

**The earlier recommendation that root policy reaches nested files does not survive.**
With full nested files, two files could set `[layer_policy]`, a deny list or a test feature
for the same source, and each key would need its own merge rule. One governing file per
source needs none. The replacement is 11 and 12.

### Decided by the builder, for owner review

The answers leave these choices. Each is the simplest one that is correct; the amendments
are written to them.

1. **The verdict of a resolved cross-app reference is today's two-app rule**: `cross_app`
   (unknown, never failing) unless `may_use` is declared; access rules judge it. A declared
   Cargo dependency is not itself read as permission.
2. **A dependency on an unproved target binds nothing and is never an external package**,
   whatever makes the proof fail. Its uses are unknown references.
3. **The declaring side's workspace supplies inheritance and renames; features are not
   read.** This is #772 and #1265 unchanged.
4. **Inside a nested workspace only authored `[apps]` make more apps.** Members with
   binaries and other manifests under it detect none. This reads answer 2 literally and
   differs from the root workspace, where each member with a binary is an app.
5. **No inheritance between rules files** (11), with the two crossings of 12.
6. **Layer protection crosses scopes; package, endpoint and centralize rules do not.** A
   file owns its layers, so it can protect them from any source. It does not own a package
   or another scope's client calls.
7. **Cross-file names exist only in `may_use`.** Access-rule source lists take globs, not
   another file's layer names.
8. **Rule IDs and authored app names of a nested file are reported as `<root>:<name>`**,
   like its layers (answer 6 names layers only). Reserved `$` rules keep their names.
9. **An exception lives in the source's file and its paths cannot leave that file's
   root.** So a deviating `may_use` pair from a nested app into a file outside its root
   takes no exception; the fix is the `may_use` list or the code.
10. **Known limit, inherited from #794 and #1131:** `may_use` needs an authored app, and
    authoring the root app at `.` absorbs every nested workspace (7). A root app at `.`
    that must declare `may_use` of a nested workspace therefore authors that workspace as
    an app in the root file too. Lifting it means letting an `[apps]` table annotate a
    detected app without `roots`, which is a change to #1131 and not proposed here.
11. **A references read is lenient per file**, as it is for the root file today: a missing
    or invalid nested file names no test feature and maps no specifier for its scope, and
    an invalid root file absorbs nothing.

### What the output looks like

For this repository after every slice, `trellis rules check` and `trellis_rules_check`:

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
`destinationLayer: "drivers/pyrefly:driver"`, and is counted under that app. An authored
rule of the nested file is `rule: "drivers/pyrefly:no-direct-io"`. `trellis_rules_explain`
filters the same instances by those names. `trellis_rules_for` on
`drivers/pyrefly/src/stream.rs` answers with that layer, a `references` table over that
scope's layers (every other file's layers are `cross_app` or `may_use`), and the scope's
own policy.

### Schema impact

Slices 1 to 3 change no shape. Slice 4 makes every change below in one `toolVersion` step,
to the next free `toolVersion` at the time it lands (other open changes hold claims on the
next numbers, so none is fixed here). The two shape changes below are the reason for the
step. It comes with one amendment to `docs/mcp-readonly-pilot-contract.md` (under
`docs/amendments/mcp-readonly-pilot-contract/`) that amends the #1376 `rules for` shape and
the `RuleDiagnostic` definition and records the measured frames.

| Surface | Change |
| --- | --- |
| `RuleDiagnostic.path` in the output schemas of `trellis_rules_check`, `trellis_rules_explain` (`src/mcp/architecture.rs`), `trellis_rules_for` and `trellis_rules_diff` | From `{"const":".trellis/rules.toml"}` to the existing `Path` definition: a located error names the file it is in. **Shape change.** |
| `trellis_rules_for` output | Each `Governance` gains `scope`: null for a path the root file governs, else `{root, rulesFile, layerPolicy, denied}` with the nested root, the nested file's path (null with the implicit layer) and that scope's policy. The top-level `rulesFile`, `layerPolicy` and `denied` stay the root file's. `rulesForVersion` becomes `rules-for:v2`. **Shape change.** |
| `ConfigDescriptor` (`rules`, `rulesFile`) everywhere | Shape and `path` unchanged. `contentHash` covers the root file and every nested file read, so `rulesHash` changes when a nested file does. Value change. |
| `sourceLayer`, `destinationLayer`, `layers[].name`, `Governance.layer.name`, `references[].layers` | Nested layers as `<root>:<name>`. These are unconstrained strings. Value change. |
| `rule` in instances, diff rows and `nextCall` | Nested rule IDs as `<root>:<id>`. The `rule` input of `trellis_rules_explain` is at most 256 bytes, so a nested rule whose reported ID is longer is a located `too_large` error in its file. Value change. |
| `apps[]` in check, the Architecture summary and `trellis_workspace_describe`; the `app` argument; `modules[].app`; `layers[].app` | One more entry per nested app; nested authored apps as `<root>:<name>`. Value change. |
| `trellis_references` `groupBy:"package"` | A nested app's group is its manifest path; a nested authored app's is `[apps.<root>:<name>]`. Site roles and specifier resolution follow each scope's file. Value change. |
| `trellis_endpoints` | No change beyond the `app` values. |
| `limitations` | New lines: a nested file not read because its workspace is absorbed. |
| CLI `trellis rules check`, `rules for`, `rules diff` (also `--base-workspace` and `patch`) | The same payloads. A diff reads each side's nested files with that side's root file; a `patch` that edits a nested file is applied to it in memory as it is to the root file. |
| Tool descriptions | One sentence each on check, explain, `rules for` and diff: results may come from nested rules files. |

**Catalog bytes: an estimate, to be measured by the slice 4 builder.** The budget is
`CATALOG_BYTES` minus the 8,192-byte `HEADROOM` (`src/mcp/catalog.rs`): 253,952 bytes. The
modern `tools/list` frame was last measured at 245,823 bytes, which leaves about 8 KB, and
open changes will move it before slice 4 lands. Estimated change, not measured:

- `RuleDiagnostic.path`: 31 bytes become a 23-byte `$ref`, in four definitions: −32;
- `Governance.scope`, with `layerPolicy` moved into a shared definition: about +260;
- four description sentences of about 120 bytes: about +480.

That is about +700 bytes. The slice 4 builder measures both frames against the then-current
catalog, before and after, and records them in the MCP amendment. If the headroom is
shorter by then, the description sentences are the first thing to cut.

### Effect on the ratchet for this repository

- **Slice 1 is the one that lowers the count.** The 576 unknown references of the three
  nested workspaces are judged: paths into `std` and declared registry packages become
  external packages and leave the population, and `mod` paths resolve inside each crate.
  The files are still in the hidden `tooling` layer, so first-party pairs are same-layer
  and conform. The record (`docs/refactoring/0.2.x/rules-ratchet.json`) is rewritten from a
  Linux measurement at that slice's merge; the estimate from #1560 is 330 to 350 in total.
- **What stays unknown after it:** what stays unknown in any proved crate
  (`rust_export_name_set_unknown`, macros), and every path through the Pyrefly driver's
  five `path` dependencies (`pyrefly`, `pyrefly_build`, `pyrefly_config`, `pyrefly_python`,
  `pyrefly_util`). Their target `vendor/` is fetched at build time and is not in the
  repository, so there is no manifest to prove (4), and their five #1271 sites are
  `rust_path_uncaptured`. Slice 2 does not change this.
- **Slices 2 to 5** change nothing here while the root file's `tooling` layer still
  selects the three manifests (7).
- **Slice 6** moves the three directories from `tooling` to their own apps and files.
  `unlayeredFiles` must stay 0, so each nested file needs a layer. Pairs inside a driver
  now have a direction, so the slice reviews the layers against the measured pairs before
  it records them.
- The four `tests/fixtures/**` manifests and `tools/synthetic-cohorts/test/composition/Cargo.toml`
  that have `[workspace]` tables are in hidden layers. Slice 1 proves them and they stay
  absorbed.

## Alternatives considered

- **Proof only, no app** (the issue's first proposal). It fixes the count, but the nested
  code stays inside the outer app's layers, against rulings 2 to 4.
- **Layers only in a nested file, with root policy reaching in** (this note's first
  draft). Answer 5 asks for the whole grammar, and inheritance then needs a merge rule per
  key.
- **Treat a declared cross-workspace dependency as an external package.** It would amend
  #1265's "path dependencies are in-repo crates, never external packages" and hide
  first-party code from the layer rules. Answer 1 asks for resolution.
- **Read a declared dependency as permission** (conforms without `may_use`). It makes a
  manifest edit a rules edit. Decision 1 keeps today's rule.
- **Detect apps inside a nested workspace as in a checkout** (members with binaries, a
  `package.json`). Answer 2 says one app unless its rules file defines more.

## Staged implementation plan

Six PRs, each mergeable alone, in this order. Slices 1 and 2 touch only the resolver;
3 to 5 only apps and rules.

### Slice 1: the resolver proves nested workspace roots

Amendment: [nested workspace roots](../amendments/rules/1569-nested-workspace-roots.md),
"Workspace roots" and "Each root has the #772 model".

- `src/references/cargo_workspace.rs`: `Workspace::new` finds every workspace root of a
  source set and builds the member model per root, with the root's directory as the base
  for `member_dirs`, `edition`, the `target` closure and `inherited`. `claims`, `discovered`
  and `absolute` stay per source set. Bindings stay within one workspace in this slice.
- `src/references/external.rs`: `Captured::member` gives the inherited `ManifestEvidence`
  row the member's own workspace root manifest path.

Tests (beside the existing ones in `cargo_workspace.rs`, and projection tests in
`src/references/classification_tests.rs`):

- A nested manifest with `[package]` and `[workspace]` proves its `src/main.rs` and
  `src/lib.rs`; a `use std::...` in it is an external package, `mod a; use a::X;` resolves
  to the nested file, and no site there has `rust_module_ownership_unproved`.
- A nested virtual root proves its members; a member-to-member path dependency resolves;
  `edition.workspace = true` and a `workspace = true` dependency read the nested root's
  tables, not the checkout's.
- A nested manifest with no `[workspace]` table that no root claims is unproved, as before.
- A nested root that a root above also claims, and one with `package.workspace`, prove
  nothing for that manifest; the workspace above is unaffected.
- Two workspaces that each have a package of one name are both proved.
- A malformed nested root manifest proves nothing and fails nothing.
- The ratchet record is rewritten from the Linux measurement, with the figures in the PR.

### Slice 2: a declared dependency binds across workspaces

Amendment: the same file, "A declared dependency binds across workspaces".

- `src/references/cargo_workspace.rs`: the `target` closure looks the dependency's
  directory up among the proved packages of every workspace of the source set, and
  `Workspace::externs` returns the other workspace's library root.

Tests:

- The outer package depends on a nested workspace's package by `path`: `use nested::X`
  resolves to the nested library's item. The same from the nested package to the outer
  one, and between two sibling nested workspaces.
- `package = "..."` binds the key; `workspace = true` reads the declaring side's root.
- A `pub(crate)` item is not visible through the name.
- A dependency on a directory with no manifest, on a nested package with no `[workspace]`
  table, and on a package whose library root two manifests name: each binds nothing, the
  path is unknown, no external package is reported, and the #1271 site is as before.
- With no declared dependency, a path that spells the other crate's name is unknown.

### Slice 3: a nested workspace is an app

Amendment: [nested workspace apps](../amendments/rules/1569-nested-workspace-apps.md).

- `src/apps.rs`: `candidates` parses a nested `Cargo.toml` that is not a root member and
  gives a workspace root `Outcome::App`; every other manifest under it is `NotApp`.
- `src/rules/apps.rs`, `evaluate.rs`, `rules_for.rs`: scopes. A file under a nested app's
  root gets the implicit layer `<root>` and never a root-file layer; the #783 table counts
  the root scope's apps. `rules for` finds a path's nested app from the retained
  `Cargo.toml` manifests of the path's ancestor directories, by keyed lookups.
- No shape change.

Tests (`src/apps.rs`, `src/rules/app_scope_tests.rs`, `src/architecture_read_apps_tests.rs`,
one MCP test):

- A root Cargo app and a nested workspace are two apps; the nested files are in layer
  `<root>`, counted under that app; a root file with no `app` key stays valid.
- A root-file pattern that matches into the nested root assigns nothing there, and the
  nested files are not unassigned.
- A hidden layer that selects the nested manifest, and an authored app at or above its
  root, each leave no nested app.
- A `package.json` and a member with a binary inside the nested workspace detect no app.
- A resolved reference from the outer app into the nested one (slice 2's fixture) is
  `unknown` with `cross_app` and does not fail the check.
- An axum route in the nested app and a `reqwest` call to it from the outer app are one
  `interfaces[]` pair and appear in `trellis_endpoints` under the `app` filter.
- A nested workspace inside a nested workspace is two apps; a file belongs to the inner.

### Slice 4: nested rules files, layers and apps

Amendment: [nested rules files](../amendments/rules/1569-nested-rules-files.md), and the
MCP contract amendment of "Schema impact".

- `src/rules/parse.rs`: after the root file and the inventory, read each nested app's file
  through the same bounded `SourceDir` read; parse it with the root file's parser; rewrite
  its paths under its root and its names to reported names; fold its bytes into
  `content_hash`; `RuleError.path` is the file the error is in.
- `src/rules/apps.rs`, `evaluate.rs`, `rules_for.rs`: nested `[layers]`, `[layer_policy]`,
  `[apps]` with `may_use` across files, and `$layers` `[[exceptions]]`.
- A key this slice does not yet evaluate (`external_policy`, a layer's `external`, `roles`,
  `rules`, `access_rules`, `centralize`, `interfaces`, `test_features`, `specifiers`) is a
  located `invalid_rules` error in the nested file that names slice 5. It is never ignored.
- `src/rules_edit.rs`: an edit whose target is in a nested scope is refused, typed.
- `src/mcp/`: the two shape changes; the next free `toolVersion`.

Tests (`src/rules/` unit tests, one CLI and one MCP test):

- Two nested layers: a downward pair conforms and an upward pair deviates and fails the
  check, named `<root>:<name>` and counted under the nested app.
- A nested pattern is relative to the nested root; a pattern with `..` or a leading `/`
  is a located error whose `path` is the nested file.
- With a nested file, a file under its root that no nested layer selects is unassigned;
  the nested `unassigned = "forbid"` makes it a `$unassigned` instance, and the root
  file's does not.
- A nested `[apps]` table splits the nested workspace into two apps with their own layers.
- `may_use`, both ways: a nested app declares the root app's layer and the resolved pair
  conforms, and a pair into an unlisted layer deviates; a root-file authored app declares
  `"<root>:<name>"`.
- A nested `$layers` exception excepts a nested pair; one whose target is outside the
  scope is a located error.
- A nested file under an absorbed workspace is not read, and `limitations` says so.
- Editing only a nested file changes `rulesHash`; a core kept for the old hash is not
  reused.
- More than 64 nested files, or bytes over the configuration bound, is `too_large`.
- `trellis_rules_for` on a nested path carries `scope`; the frame test passes and the PR
  reports both frames before and after.

### Slice 5: the rest of the grammar in a nested file

Same amendment. One PR, or two if review asks: policies and access rules; then roles,
rules, centralize, wrappers, test features and specifiers.

- `[external_policy]` and a layer's `external`; `[[access_rules]]` with layer protection
  across scopes; `production = false` and `$non_production`; `declare_only_in`.
- `[roles]` and `[[rules]]`; `[[centralize]]`; `[interfaces] wrappers`; `test_features`
  and `[[specifiers]]`, which reach the references projection per scope.

Tests, one per row of the section table that this slice turns on, each with a root-file
counterpart that must not reach the nested scope:

- a nested deny list makes a nested source's edge a `$external` deviation, and the root
  file's deny list does not;
- a root-file access rule protecting a root layer judges a nested source that reaches it
  through a declared dependency, and a nested rule protects a nested layer from an outer
  source;
- a `production = false` nested layer makes an outer production reference into it a
  `$non_production` deviation;
- a nested package selector judges only nested sources;
- a nested `[[rules]]` instance is reported as `<root>:<id>` and excepted by a nested
  exception;
- a nested `[[centralize]]` counts only nested owners;
- a nested `test_features` name turns a gated nested site into a test site and leaves an
  outer site with the same gate as production;
- a nested wrapper and a nested specifier apply to nested files only.

### Slice 6: Trellis's own nested apps (ruling 4)

- `.trellis/rules.toml`: remove `drivers/**` and `tools/metrics-oracle/**` from `tooling`.
- Add `drivers/rust-analyzer/.trellis/rules.toml`, `drivers/pyrefly/.trellis/rules.toml` and
  `tools/metrics-oracle/.trellis/rules.toml`, each with layers by import direction, drafted
  from the measured pairs and reviewed. The Pyrefly driver's file names `fault-injection`
  in `test_features` if its gated code needs it.
- Rewrite the ratchet record from a Linux measurement; `unlayeredFiles` stays 0.

Acceptance: `trellis rules check` on this repository lists the three apps with their own
layers, has no unassigned file and no new unexcepted deviation, and `trellis_endpoints`
still answers. The existing `rules` and `ratchet` lanes check it; no new test.

## Out of scope

- A nested package with no `[workspace]` table (answer 3).
- Implicit path-dependency members, custom target roots and `build.rs` crate roots: all as
  #1265 leaves them.
- Semantic evidence for nested workspaces. The rust-analyzer producer runs on the root
  workspace only, so a nested app's references are native-only.
- Nested rules files for apps of other kinds (a nested `package.json` or `pyproject.toml`
  app outside any nested Cargo workspace). They keep today's behaviour: layers in the root
  file, named by `app`.
- Rules edits, the proposal prompt and the browser's editing for nested files.
- Annotating a detected app with `may_use` without authoring it (decision 10).
- Any defense against a hostile nested rules file beyond the existing bounded,
  symlink-safe configuration read. It is same-user checkout configuration, like the root
  file (T00).
