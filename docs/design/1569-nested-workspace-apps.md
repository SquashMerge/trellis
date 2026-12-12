# Design: nested Cargo workspaces as separate apps (#1569)

**Status: proposed design, revised to the owner's answers of 2026-12-06 and to the design
review of [PR #1580](https://github.com/SquashMerge/trellis/pull/1580).** No product code
is in this change. The proposed contract text is in four amendment files, each marked
*proposed* and each ratifiable on its own, in slice order:

- [nested workspace roots are proved](../amendments/rules/1569-nested-workspace-roots.md) (slice 1);
- [a declared dependency binds across workspaces](../amendments/rules/1569-cross-workspace-dependencies.md) (slice 2);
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

Every reference the Rust name resolver reads in a nested package that is its own Cargo
workspace is `unknown` with the reason `rust_module_ownership_unproved`. (Interface
evidence is extracted separately and is not affected; a #1271 structural site is never
emitted from such a package, because it has no proved crate root.) In this repository that is `drivers/rust-analyzer`,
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
  its target roots feed `claims` (a file two packages name is `shared`), its target
  directories feed `discovered`, and an absolute target path sets `absolute`.
- Those three set-wide facts do not guard every proof. `Workspace::crate_root` and
  `Workspace::externs` read `set.roots`, which holds each file that exactly one **proved
  crate target** names: one member's library or its binary. A library and a binary of one
  member that name one file give no root. `shared` is read by `Workspace::uniform_paths` (the
  edition proof) and `Workspace::crate_manifests` (which packages a root binds, its #1271
  sites and its #1269 declarations); `discovered` and `absolute` by the edition proof only.
  So a file that a retained non-member also names is still a crate root for module
  ownership today; it only loses its package bindings and its edition proof.
- An inherited `path` is joined to the checkout root in three places: the `target` closure
  (`join("", ...)`), `Workspace::path_dependencies` (`("", path)`), and the external
  declaration reader in `src/references/external.rs` (`source(entry, "")`).
- With no top-level `Cargo.toml`, `Workspace::new` proves nothing for the source set.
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
Three ratified amendments build on it:

- [#1265](../amendments/rules/1265-cargo-member-packages.md): each proved crate root binds
  its own manifest's packages. Its list of what stays unknown includes "implicit
  path-dependency members and nested packages outside the members".
- [#1269](../amendments/rules/1269-dependency-declarations.md): the declaration policy
  judges the Cargo declarations of "only the #772 members".
- [#1271](../amendments/rules/1271-path-reach-sites.md): each Cargo `path` dependency entry
  of a proved member is a structural `import` site from its crate root to the dependency's
  library root, "for a member and for a crate outside the members alike". It binds no name.

`docs/semantic-evidence/contract-v1.md`, `docs/local-topology.md` and the decisions under
`docs/semantic-evidence/decisions/` do not state the member rule. The module comment at the
top of `src/references/cargo_workspace.rs` repeats it.

The existing rules each amendment changes. Everything not listed is preserved.

| Amendment | Where | Sentence | Change |
| --- | --- | --- | --- |
| roots | `rules.md`, "What a reference means" | "the members are the retained nested `Cargo.toml` directories that the captured root `[workspace] members` literal paths and simple globs match and `exclude` does not, plus the root package" | Holds for each workspace root; a package is a member only of the one root that claims it. |
| roots | same | "inherits a root `[workspace.dependencies]` `path` with `workspace = true`" | The root is the member's own workspace root, and the path is read from that root's directory. |
| roots | #1265, "Which crates bind packages" | "nested packages outside the members" stay unknown | A nested workspace root and its members are proved. |
| roots | #1265, "Inheritance" | "takes the root manifest's `[workspace.dependencies]` entry" | The member's own workspace root's entry. |
| roots | #1269 | "Only the #772 members are checked" | The members of every workspace root; a `declare_only_in` name means every proved member of that name. |
| roots | #1271, "The sites" | "inherits one with `workspace = true` from the root's `[workspace.dependencies]`" | From the member's own root, read from that root's directory; newly proved members give sites. |
| dependencies | `rules.md`, "What a reference means" | "names another member's library root" and "a path dependency outside the members prove nothing" | Also a proved package of another workspace. |
| apps | `rules.md`, "Amendment (#783)" | "A nested Cargo package that is not a workspace member is not detected." | A nested workspace root is detected as an app. |
| apps | `rules.md`, "Implementation notes (#784)", outcome table | "Nested `Cargo.toml` that is not a workspace member: no app; never parsed for identity" | A nested workspace root is an app. |
| apps | `rules.md`, "Amendment (#783)", the detected-apps table | "Two or more: every ordered layer names its app" | Counts the apps of the rules file's own scope. |
| apps | `rules.md`, "Start with reviewed layers" | "Path assignment uses the most specific matching patterns" | A file's layer paths stop at a nested app's root. |
| rules files | `rules.md`, "One code snapshot, separately identified configuration" | "The one current-file exception is root `.trellis/rules.toml`" | Also each nested app's own file. |
| rules files | `rules.md`, "Roles and constraints" | "The closed top-level keys are ..." | The same keys in a nested file, each scoped to its root. |
| rules files | `rules.md`, "Amendment (#794)" | a detected app survives outside the authored roots | In a nested file, authored apps replace the detected nested app. |
| rules files | `rules.md`, "Amendment (#988)" | "The key applies to the whole checkout, not to one app" | It applies to the declaring file's scope. |
| rules files | `rules.md`, "Amendment (#1131)" | `may_use` lists "layer names of that app" | The app may be another file's; its layers are named as its own file names them. |
| rules files | #1267, "Scope" | "Layer assignment is checkout-wide" | Each file assigns the files of its own scope. |
| rules files | #1266 and #1268, "Exceptions" | an exception names a rule and a file pair | For a pair with an end outside the rule's file, the exception lives in the root file. |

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
- **Who computes the assignment.** The Architecture core keeps the whole checkout's
  assignment as its `AppPart` (`app_part`, `remember_app_part` in
  `src/architecture_core.rs`). Since [#1566](https://github.com/SquashMerge/trellis/pull/1566)
  the owner computes it before it publishes a core. `EvidenceResponse::app_assignment_at`
  in `src/architecture_read.rs` consumes the kept part, and computes it lazily
  (`app_part_at`: one whole-checkout projection and evaluation) only for a core built for
  one read.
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
layer, through `drivers/**` and `tools/metrics-oracle/**`), and the Rust references its name resolver
reads are all unknown. Its routes and plain client calls are still extracted, but a Rust client call is a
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
- A proposal (`patch`) knows one rules path: `classify` in
  `src/architecture_core/proposal.rs` treats only `RULES_PATH` as rules, and
  `proposed_rules` in `src/rules/patch.rs` applies only that file's hunks.

## The proposed model

Terms used below. The **root file** is the checkout's `.trellis/rules.toml`. A **nested
app** is a nested Cargo workspace that the file above it has not absorbed. A **nested file**
is `<root>/.trellis/rules.toml` at a nested app's root. A file's **scope** is the set of
indexed files it governs. A **reported name** is how a layer, authored app or rule ID of a
nested file appears in results: `<root>:<name>`.

### Proof (ruling 1, answer 3): slice 1

1. **Nested roots.** The checkout root's model is built first, exactly as today. A retained
   nested `Cargo.toml` is a nested root when it parses, has a readable `[workspace]` table
   and has no `package.workspace` key. Cargo treats a manifest with that table as a
   workspace root wherever it sits, so the manifest alone proves it. A checkout with no
   top-level manifest can have nested roots. A nested package with no `[workspace]` table
   is never a root (answer 3).
2. **Claims.** A root claims its own package, when it has `[package]`, and each retained
   manifest below it whose directory, relative to the root's, matches its `members` and no
   `exclude`. Only the root's own table is read for this. A matched manifest that cannot
   be read or parsed is claimed and gives no member. A root also reserves its own manifest
   for the test below, even when it is virtual; that does not make it a package. A
   checkout root manifest that is missing or gives no model claims nothing and does not
   stop a nested root from being proved.
3. **A nested root is proved only when it is disjoint from every other root**: the
   checkout's root and every other nested root, proved or not, so two nested roots that
   overlap are both unproved, and one that overlaps the checkout's root is refused while
   the checkout root's proofs stay. The test reads manifests only, in one sorted pass. A
   nested root `N` is disjoint when:

   | Condition | What it rules out |
   | --- | --- |
   | **Claims.** No manifest `N` claims or reserves is claimed or reserved by another root. | A package with two roots, in either direction, an outer root that lists the nested root's own package, and a root that lists another root's virtual manifest. |
   | **`package.workspace`.** Every manifest `N` claims that has the key names `N`'s directory, and every retained manifest whose key names `N`'s directory is one `N` claims. | A member that says it belongs elsewhere, and a package elsewhere that says it belongs to `N`. |
   | **Containment.** No `members` or `exclude` entry of `N` leaves `N`'s directory: through `..`, absolute or drive-qualified (`C:/outside`). For every package `N` claims, the library root, as a normalized checkout-relative path, is inside that package's own directory; a `[lib] path` that leaves it through `..`, or that is absolute or drive-qualified, fails. The binary root is always the package's own `src/main.rs`. The checkout root's own matching is unchanged. | A nested package whose library is a file somewhere else in the checkout: another package's `build.rs`, or a file no manifest names. |
   | **Module directories.** For every library and `src/main.rs` candidate the existing member model admits for a package `N` claims, read in its own workspace, the root file's directory is not the same as, above or below the root-file directory of any such target of a package another root claims, nor the checkout's own `src`, which is always reserved. A package with `autobins = false` and a library elsewhere does not hold its `src`. | One file as the target root of two crates, a module that becomes a crate root, and an ordinary module two crates reach. A crate's modules live in its root file's directory, so directories that do not nest cannot share one. |

   A nested root that fails is not proved and adds nothing. Results are then what main
   gives, except that a site with no crate root in a file under that root's directory is
   unknown with `rust_nested_workspace_overlap`, where main says
   `rust_module_ownership_unproved`. The site was unknown either way; the reason
   makes the refusal visible. Only that reason changes: it changes in a file with no owner
   under a deeper proved root too, and a site whose crate that deeper root proves is
   unaffected. Overlapping layouts are a documented limit; the appendix
   lists what lifting it would need.

4. **Each proved nested root has the #772 and #1265 model for its members**, read from its own
   directory: library and binary roots, crate names, member-to-member bindings, renames,
   external packages, and what `workspace = true` and `edition.workspace = true` inherit.
   An inherited `path` is read from the root's directory, in all three places that read it
   today (member bindings, #1271 sites, external declarations and conflicts).
5. **The set-wide guarantees are the ones that exist today, applied across every
   workspace** (see "How the Rust resolver decides ownership"). They are pinned, not
   strengthened:
   - the checkout's `src/lib.rs` and `src/main.rs` stay crate roots by convention;
   - a file is a crate root only when exactly one proved crate target, of any workspace,
     names it: a library and a binary of one package that name one file give no root, as
     today;
   - a module is resolved only when exactly one crate root reaches it, as today;
   - a file that two retained package manifests name as a target root, member or not,
     binds no packages beyond `std`, `core` and `alloc`, gives no #1271 site and no #1269
     row, and has no edition proof. It is still a crate root for module ownership;
   - a target directory another package discovers in, and an absolute target path anywhere
     in the source set, withhold the edition proof only.
6. **What slice 1 changes for other consumers**, with no name bound across workspaces yet:
   - **#1271.** Each newly proved member gives one structural site per `path` entry, in
     every declaring table. The destination is read from the target directory's own
     captured manifest, so a site can already reach a crate of another workspace.
   - **Names.** A `path` dependency whose target is not a member of the same workspace
     binds nothing in slice 1: the name is bound but unproved, as today.
   - **#1269.** The declaration policy's members are the proved members of every
     workspace, so a nested member gives `$declarations` rows under the existing policy. A
     `declare_only_in` name means every proved member of that name, in any workspace.
     For a proved nested root `unprovedManifests` lists what it lists for the checkout's
     root; a nested root that is not proved adds nothing to it.
   - **#1269 comparisons.** A single check cannot tell that an unreadable manifest used
     to be a workspace root, so it reports nothing. A comparison can: a declaration needs
     its member's manifest and its own workspace root's manifest, direct or inherited.
     When that root is still retained on the lacking side and is not a proved root there
     (unreadable, unparsable, an unreadable `[workspace]`, a gained `package.workspace`, or
     refused), the rules diff says `unconfirmed: unknown`, on repair too, and the ratchet
     says lost coverage when the proof newly fails. The root is the one the member
     belongs to in the workspace model, never a root that is only above it in the tree: a
     declaration removed with its member and that root still proved is a normal fix,
     whatever another root does. A root that is gone, or whose `workspace` key was
     removed, is a membership change, as removing a `members` entry is today. A package
     with no cited manifest keeps #1269's existing fallback and no more. The two sides
     exchange this through a CLI-only field of the check payload, `nestedWorkspaceRoots`
     (the proved roots with their members, and the retained nested manifests that are no
     proved root), which MCP leaves out as it leaves out `unprovedManifests`. The
     ratchet's record adds the optional `declarationRootsByPackage`, each package's
     actual nested roots apart from the manifests it needs, and tests only those against
     the measurement's nested `unproved`; a record without it reads as before.
   - **External packages.** A nested member binds its own manifest's packages; an inherited
     registry entry carries both `ManifestEvidence` rows, the second naming its own root.

### A declared dependency (answer 1): slice 2

7. **A declared dependency binds across workspaces.** A `path` dependency binds its name
   to the target's library root when the target directory holds a proved package of *any*
   workspace of the source set. Cargo accepts such a dependency in both directions between
   an outer package and a nested workspace. The rule is #772's member binding with the
   "same workspace" condition removed:

   | Question | Answer |
   | --- | --- |
   | What is proved | Two manifests: the entry in the declaring package's own manifest, and the target directory's own manifest, which its own workspace's model must prove (3 to 5), with a library root it owns alone. |
   | Which tables | `[dependencies]` and `[dev-dependencies]`, also under `[target.*]`, as #1265. Build tables bind nothing in lib and bin sources. |
   | The bound name | The entry's key when it has `package = "..."`, otherwise the target's crate name, from the target's manifest. |
   | The package check | The entry's `package`, or its key, must be the target manifest's `package.name`. |
   | `workspace = true` | Inherits from the **declaring** member's own workspace root, with that entry's `path` (read from that root's directory) and `package`. The target's workspace tables are never read for the binding. |
   | Features, `optional`, target `cfg` | Not read on either side, as today. |
   | Editions and visibility | Each side's own edition proof. Only `pub` items are visible through the name. |

8. **An unproved target binds nothing**, whatever makes its proof fail: no retained
   manifest (the Pyrefly driver's `vendor/` crates), a manifest that does not parse, a
   nested package no root claims, a nested root that is not disjoint, a library root not
    owned alone. The path is unknown and is never read as an external package.

    **New names are chosen together, and an existing name is never taken away.** In each
    crate, every cross-workspace entry is grouped by its effective extern name (the key of
    a renamed entry, else the target's crate name) before any is bound.
    - If the crate binds that name without these entries, a binary's own library included,
      that binding stays and the new entries bind nothing. A placeholder created by the
      same newly admitted entries is not an existing binding.
    - New entries reaching the same proved library target bind it once.
    - New entries reaching distinct proved targets bind none; a path through the name is
      unknown with `rust_dependency_conflict`.

    The result is independent of entry, manifest and table order. Cargo fails such a crate
    with `E0464`; unrelated paths keep resolving. An unproved entry behaves as #1265 says.
    With no declared dependency, nothing resolves across.

Resolution stays blind to apps and rules: 1 to 8 hold whether or not the nested workspace
is an app.

### Apps and the boundary (ruling 2, answers 2 and 4): slice 3

9. **One eligibility rule.** A nested workspace root is a nested app candidate exactly
   when the proof model proves it (3). A nested root that is not disjoint is no app, and
   its files stay ordinary files of the scope around it.
   App detection reads this from the same model as the resolver, not from `Members` in
   `src/apps.rs`, which reads `exclude` and malformed patterns differently. (Detection of
   the root workspace's member apps keeps its #784 rules.)
10. **A candidate detects one app** of kind `cargo` for its whole workspace, with or
    without a binary. No other manifest under it detects an app.
11. **Absorption, one rule at every level.** The rules file that governs the directory
    above a candidate absorbs it when a hidden layer of that file selects its manifest
    (#783), or an authored app of that file has a root at or above it (#794). An absorbed
    workspace is plain files of that file's scope and its own rules file is not read. A
    deeper candidate inside it is then judged by the same file, on its own: an authored root
    above both absorbs both; a hidden layer absorbs only the manifests it selects.
12. **Scopes.** Every indexed file is governed by exactly one rules file: that of the
    innermost nested app whose root contains it, else the root file. A path's scope depends
    only on the retained manifests and rules files at its ancestor directories, so
    `rules for` can still find it by keyed lookups. A nested app with no file of its own is
    one implicit ordered layer, `<root>`.
13. **A reference between two apps** is judged as between any two apps today: `cross_app`
    under `$layers` unless the source's app declares `may_use`; a rule that protects the
    destination layer judges it. API interactions need no extraction change.

### A nested rules file (ruling 3, answers 2, 5 and 6): slices 4 and 5

14. **A nested file is a complete rules file for its scope.** It takes every key the root
    file takes. Every path and glob in it is relative to its root and cannot leave it.
    Every name in it is local. What it declares assigns, selects and judges the files of
    its scope. Nothing is inherited from the root file.
15. **Its `[apps]` tables replace the detected nested app** (answer 2): with one table or
    several, those are the scope's apps, and a file of the scope outside every authored
    root is in no app, as a file outside every app root is in a checkout. An authored root
    absorbs a deeper candidate at or under it (11), so a nested file that authors an app at
    `.` governs every workspace below it.
16. **Two things cross scopes, and only these.** A rule that protects a layer (an access
    rule with a `{layer}` selector, and `$non_production`) judges every source in the
    checkout that reaches that layer. And `may_use` may name an app of another file.
17. **`may_use` resolves the app first, then its layers.** The key names one app: an app
    of the declaring file by its local name, or any app of the checkout by its reported
    name. A key that matches two or more distinct apps is a located `ambiguity` error (a
    root-file app matches by both names and is one app); it is
    never resolved by preference. Each listed layer is then looked up **among that app's
    layers**, by the name its own file gives it. So `may_use = { trellis = ["shared"] }` in
    a nested file means the root app's `shared`, whether or not the nested file has a
    `shared` of its own.
18. **Reported names are unique.** A layer, authored app or rule ID whose reported name
    equals another declaration's of the same kind (a root-file layer literally named
    `drivers/pyrefly:stream`, say) is a located `ambiguity` error at the declaration read
    later, outside in. Internally each keeps its identity: its file and its local name.
19. **Exceptions.** An exception lives in the file that owns the rule when both ends of the
    pair are under that file's root: the source's file for `$layers`, the protecting file
    for an access rule or `$non_production`. When one end is outside that root, the
    exception lives in the root file, which can name every file by its checkout-relative
    path and every rule by its reported ID. Every instance that takes an exception today
    still takes one.
20. **One capture per read.** A read captures the root file and every nested file once,
    bounded, and builds one scope map against the pinned snapshot's manifests. That one
    bundle and its one `contentHash` serve the reference projection, the prepared rules,
    the Architecture owner's core and `AppPart` (#1566), `rules for`, and each side of a
    diff. Nothing reads a second copy.

Section by section, for a rules file `F` with root `R` (the root file has `R = .`):

| Key | In `F` |
| --- | --- |
| `version` | Required, `1`. |
| `[layers.<name>]` `paths` | Relative to `R`. They assign files of `F`'s scope only. Most-specific matching and ambiguity are decided among `F`'s layers. Reported as `<R>:<name>`. |
| layer `order`, `shared`, `display`, `production` | As today, among `F`'s layers. |
| layer `app`, `apps` | Name the apps of `F`'s scope. The #783 table counts those apps only. A shared layer that omits `apps` serves every app of the scope. |
| layer `external` | Assigns an external package to a layer of `F` for edges whose source is in `F`'s scope. |
| `[layer_policy]` | `peers` and `shared_outbound` apply between `F`'s layers. `unassigned = "forbid"` makes each unassigned production file of `F`'s scope a `$unassigned` instance. |
| `[external_policy] deny` | Judges external edges whose source is in `F`'s scope. With `declarations = true`, judges the Cargo declarations of the packages whose manifest is in the scope. |
| `[apps.<name>]` `roots` | Relative to `R`; `.` is `R`. In the root file, #794 unchanged. In a nested file, see 15. Reported as `<R>:<name>`. |
| `[apps.<name>]` `may_use` | See 17. |
| `[roles.<name>]`, `[[rules]]` | Roles select declarations in files of `F`'s scope. A rule's instances are those declarations. IDs are reported as `<R>:<id>`. |
| `[[access_rules]]` selecting `{layer}` | The layer is one of `F`'s. Every observed production edge into it is an instance, from any scope (16). Test sites go to `testOnly`, a source in the layer itself is no instance, and an unproved destination stays unknown, all as #1266. A source of another scope is in none of `F`'s layers. The globs of `allow_only_from` and `forbid_from` are relative to `R`: the root file's can list a nested source, and a nested file's cannot list a source outside `R`. So under a nested `allow_only_from` every outside source deviates, and a nested `forbid_from` cannot name one. |
| `[[access_rules]]` selecting a package, npm scope or endpoint | Judges edges and client calls whose source is in `F`'s scope. |
| access `within`, `declare_only_in` | The layer's own files; the Cargo declarations of the packages whose manifest is in the scope, the names being proved members with a manifest in the scope. |
| `production = false`, `$non_production` | The layer is one of `F`'s. No production source anywhere in the checkout may reach it (16). A source in a `production = false` layer of any file is exempt. |
| `[[centralize]]` | Counts the owners among client calls in `F`'s scope. A resource rule in any file of the bundle opens interface extraction, also in a checkout with one app. |
| `[[exceptions]]` | See 19. In a nested file: paths relative to `R`, and a rule of `F`, `$layers` or `$non_production`. In the root file: also a nested file's rule by its reported ID. |
| `[interfaces] wrappers` | Shape client calls in files of `F`'s scope; `root` is relative to `R` and `app` is an app of the scope. |
| `test_features` | The Cargo features that gate test code for reference sites in files of `F`'s scope. |
| `[[specifiers]]` | Map import specifiers for importing files of `F`'s scope; `dir` and `exact` targets are relative to `R`. |

**Precedence.** A source file's layer, policy, roles, wrappers and features come from the
one file that governs it, so two files never set the same thing for it. The only rules of
another file that can judge a pair are that file's layer-protecting rules (16). They add
their own instances beside the source file's `$layers` instance, as `$layers` and
`$external` can both report one edge today; neither overrides the other. An exception
excepts the instances of the one rule it names. When the file above absorbs a nested
workspace, that file wins.

**The earlier recommendation that root policy reaches nested files does not survive.**
With full nested files, two files could set `[layer_policy]`, a deny list or a test feature
for the same source, and each key would need its own merge rule. One governing file per
source needs none.

### Decided by the builder, for owner review

The rulings and answers leave these choices. Each is the simplest one that is correct, with
its reason; the amendments are written to them.

Proof and resolution:

1. **A nested root is proved only when it is disjoint from every other root.** Every
   overlap gives some file two readings in Cargo; refusing the nested root leaves main's
   results alone and needs no rule per overlap.
2. **Two overlapping nested roots are both unproved.** Neither has a better claim, and
   the result must not depend on order.
3. **Disjointness of modules is tested by directory, from manifests.** It is cheap and
   needs no module reach. It also refuses some layouts that do not overlap, such as a
   workspace under the root package's `src/`.
4. **A refused nested root is visible as an unknown reason on its sites**, not as an error:
   `rust_nested_workspace_overlap`. The checkout still indexes and checks. New members
   count toward the existing bounds; there is no separate admission rule for them.
5. **The set-wide guarantees are pinned as they are, not strengthened: one proved crate
   target per root file, one root per module.** Making a non-member's claim block module
   ownership would change the root workspace's behaviour, which nobody asked for.
6. **A `declare_only_in` name means every proved member of that name.** Two workspaces may
   reuse a name, there is no syntax to tell them apart, and an ambiguity error would be one
   the author could not fix.
7. **A dependency on an unproved target binds nothing and is never an external package**,
   and the declaring side's workspace supplies inheritance and renames; features are not
   read. This is #772 and #1265 unchanged.
8. **The verdict of a resolved cross-app reference is today's two-app rule**: `cross_app`
   unless `may_use`. A declared Cargo dependency is not itself read as permission, so a
   manifest edit is never a rules edit.

Apps and scopes:

9. **Inside a nested workspace only authored `[apps]` make apps.** This reads answer 2
   literally. It differs from the root workspace, where each member with a binary is one.
10. **Files outside every authored root of a nested file are in no app.** It is #794's
    rule for a checkout with no surviving detected app.
11. **Absorption is one rule at every level, and a deeper candidate is judged on its own
    by the absorbing file.** Otherwise absorbing a workspace would silently decide its
    children too.
12. **App detection of nested roots reads the resolver's model.** Two readers of `members`
    and `exclude` would disagree on edge cases.

Rules files:

13. **No inheritance between rules files.** A merge rule per key is the alternative.
14. **Layer protection crosses scopes; package, endpoint and centralize rules do not.** A
    file owns its layers. It does not own a package or another scope's client calls.
15. **A nested source list cannot name an outside source.** Its globs stay under its root,
    like every path in it.
16. **A cross-scope exception lives in the root file.** It is the one file that can name
    both ends and every rule without new path syntax.
17. **`may_use` resolves the app, then that app's layers, and an ambiguous key is an
    error.** Local-first lookup of layers picked the wrong layer when two files share a
    layer name.
18. **Reported names must be unique; a collision is a located error.** Results identify a
    rule, layer and app by name.
19. **Rule IDs and authored app names of a nested file are reported as `<root>:<name>`**,
    like its layers (answer 6 names layers only). Reserved `$` rules keep their names.
20. **At most 64 nested files; the configuration byte and collection bounds are shared by
    all files; the first error wins, root file first, then nested files in root order.**
    Bounded, deterministic, and the same error on every read.
21. **A references read is lenient per file**, as it is for the root file today.
22. **A `patch` that touches a nested rules file is refused, typed, until slice 6.** A
    proposal that ignored the hunk would answer for rules nobody proposed.
23. **Known limit, inherited from #794 and #1131:** `may_use` needs an authored app, and
    an app authored at `.` absorbs every workspace below it. Lifting it means letting an
    `[apps]` table annotate a detected app without `roots`, a change to #1131.

### Proofs withdrawn by this change

**None.** The invariant slice 1 guarantees is: **a proved nested root gives crate
ownership only to files under its own directory, and to none that a crate of another root
owns.** So no reference resolved on main becomes unknown, and no file outside a proved
nested root gains or loses a crate root, a module owner, a binding, a package or an
edition proof. The checkout root's model is built first and is not revised.

What could carry ownership out of a nested root, checked one by one:

| Path in a manifest or source | Gives ownership? | Outside the root? |
| --- | --- | --- |
| `[lib] path` | Yes: the library root and the modules below its directory. | No. Containment refuses the root when the path leaves the package. |
| `src/main.rs` binary root | Yes. | No. It is always in the package's own directory. |
| `mod` items | Yes, within the root file's directory. | No. That directory is inside the package, and the package inside the root. |
| `build.rs`, `[[bin]]`, `[[example]]`, `[[test]]`, `[[bench]]` paths | No. They are not crate roots (#1265). They feed the set-wide guards (`shared`, `discovered`, `absolute`), once per retained manifest whether or not its workspace is proved. | Not applicable. |
| `#[path = "..."]` | No. It makes no module-ownership edge; it is a #1271 reach site. | The site may name an outside file. That file's owner and edition proof do not change; the #1165 limit on a file aliased this way is the documented one. |
| `include!` | No. A #1271 reach site only. | As `#[path]`. |
| A `path` dependency | No. A #1271 site, and in slice 1 a name only within one workspace. | The site may reach the outer package. An outer `workspace = true` path into a nested package keeps its outer base and its site, as on main. |

Every layout raised in the design review, run with Cargo 1.98.1 offline, either is refused
and keeps main's results, or is disjoint and only adds proofs under the nested root:

| Layout from the review | Condition it fails | Result |
| --- | --- | --- |
| The outer root lists `inner/member` and `inner` lists `member` (two editions; 2018 against 2015 changing binary discovery; a disputed inherited `path`) | Claims | `inner` is refused. The member is the outer root's, as on main. |
| The outer root lists a nested root's own package | Claims | Refused. The package is the outer root's member, as on main. |
| `dep-a` and `inner/dep-b` both with `[lib] name = "clash"`, the member claimed by both roots | Claims | Refused. `clash` binds `dep-a`, as on main. |
| A member of the nested root with `package.workspace` naming another directory, or a package elsewhere naming the nested root | `package.workspace` | Refused. An outer member with such a key, not involving a nested root, is proved as on main. |
| The outer package and a nested package name one library file (`../src/shared.rs`) | Module directories (the same) | Refused. The file is the outer package's crate root, as on main. |
| `inner` with `[lib] path = "../legacy/build.rs"`, `legacy` an unclaimed package with that build script; or `[lib] path = "../extras/lib.rs"`, a file no manifest names | Containment | Refused. Neither file gains an owner, as on main. |
| `src/inner/Cargo.toml` with `[lib] path = "mod.rs"`, and the outer crate has `mod inner;` | Module directories (below) | Refused. `mod.rs` resolves in the outer crate, as on main. |
| The same with `[lib] path = "nested.rs"` and both crates reaching `leaf.rs` | Module directories (below) | Refused. `leaf.rs` resolves in the outer crate, as on main. |
| A manifest with both `[workspace]` and `package.workspace` | Not a nested root | A plain package, as on main. |
| A nested manifest that does not parse, with an outer member below it | Not a nested root | The member is proved, as on main. |
| The inner root lists nothing, or excludes the member the outer root lists | None: disjoint | The inner root is proved for its own package; the member is the outer root's, as on main. |
| A retained non-member names a nested root's file as a target | None: no root claims the non-member | The nested root is proved; the file is a crate root with no package bindings, by the pinned set-wide rule. Nothing on main is involved. |

### Rule verdicts that new evidence can change

This is not a proof withdrawn. References and client calls that were unknown become
evidence, and the rules then judge more. The table is for one question, slice by slice:
**can a row whose source is outside a proved nested root change?** Rows whose source is
inside one are new or change in every slice, under every rule that judges references,
declarations or client calls. Existing destination rules are unchanged; in particular, a
new #1271 site may reach a file outside the nested root.

"Slice 3 and later" is for a nested root that becomes its own app. A nested workspace the
root file absorbs stays in the root scope: for it the slice 1 and 2 columns hold for good,
because the root file chose to govern it.

| Rule kind | Slice 1 (proof) | Slice 2 (declared dependency) | Slice 3 and later (own app and scope) |
| --- | --- | --- | --- |
| `$layers`: order, `peers`, `shared_outbound` | No. A #1271 import from an outer file into a nested package is a row on main already and does not change. | **Yes.** An outer call through a declared dependency resolves into the nested library, so the outer file's row gains the site, or is new. | **Yes.** The nested files leave the root file's layers for the app's own, so every outside row into them, the #1271 ones included, is between two apps: `cross_app` unless `may_use`. |
| `$external`: deny list, a layer's `external` | No | No | No for outside sources. The root file stops judging the nested sources. |
| `$declarations`, `deny` with `declarations = true` (#1269) | No | No | No for outside members. The root policy stops checking the nested members. |
| `declare_only_in` (#1269) | **Yes, validation.** A name that names only a nested member was a `reference` error and is valid. | As slice 1 | **Ends.** The name is a `reference` error in the root file again. |
| Access rule selecting a layer | No. It already judges #1271 imports, as on main. | **Yes.** A resolved outer reference into a protected layer that holds nested files is a new instance. | **Stays, by design:** layer protection crosses scopes. The layer may now be the nested app's own. |
| Access rule selecting a package, npm scope, path (#1270) or endpoint (#1273) | No | No | No for outside sources. Root rules stop judging nested sources. |
| `within = "forbid_calls"`, calls not judged (#1475) | No | **Yes**, when the root file puts the outer and the nested file in one layer. | **Ends.** The nested files are in no root-file layer. |
| `$non_production` (#1268) | No. It already judges #1271 imports. | **Yes**, for a resolved production reference into a `production = false` layer that holds nested files. | **Stays, by design.** |
| `$unassigned` (#1267) | No | No | **Yes.** The nested app's files are assigned to its own layer, so the root file's count loses them. |
| `[roles]` and `[[rules]]` | No. They use producer bindings, and no producer runs on a nested workspace. | No | No |
| `[[centralize]]` (#1273) | **Yes.** A Rust client call in a newly proved member is a site (#1274) and can be a second owner, so an outside owner's row goes from conforms to deviates, even in a filtered check. | As slice 1 | **Ends.** Owners are counted in the root scope only. |
| `[[exceptions]]` | No | An exact-pair exception also covers the pair's new sites. | A pair that crosses scopes is excepted from the root file. |
| The ratchet | Totals: unknown references fall, `unprovedManifests` can grow | Totals | Totals; the record is rewritten |
| `interfaces[]`, `trellis_endpoints` | No | No | **Yes.** The nested app is an app, so calls between it and other apps are interface pairs. |

**Slice 2's column is the owner's answer 1 at work:** a declared dependency resolves, and
the resolved reference is judged. **Slice 3's "ends" need code:** assigning the implicit
layer does not by itself make the centralize and declaration evaluators scope-aware, so
both exclusions are in the slice 3 contract and tests.

**Order.** The plan keeps the order and pins each "Yes" above as an expected result in its
slice. The alternative for the two slice 1 effects is to land the scope boundary with the
proof; see "Needs owner ruling".

**This repository, measured.** The nightly check of run 47654784504 has 9,548 instances
(4,291 production, 5,257 test-only), and every one is a `$layers` row. The root rules
file has no `[[centralize]]`, no `[external_policy]`, no access rule, no role and no
`declare_only_in`, so neither affected rule kind exists here. No Rust source under the
nested roots makes an HTTP client call. No row with a source outside the nested roots has
a Rust destination inside one. The rows that will change in slice 1 have their source
under one of the eight nested roots and are unknown with `rust_module_ownership_unproved`:
**7 production rows** (`drivers/pyrefly/` 3, `drivers/rust-analyzer/` 3,
`tools/metrics-oracle/` 1) and **13 test-only rows** (`drivers/pyrefly/` 4,
`drivers/rust-analyzer/` 2, `tests/fixtures/resident-ra/build-inputs/` 3, the
`scip-rust-analyzer-dispatch` and `scip-rust-analyzer-packages` fixture workspaces 1 each,
`tools/metrics-oracle/` 1, `tools/synthetic-cohorts/test/composition/` 1). The query, over
`instances` and `testOnly` of `rules-check.json`: rows whose `target.path` starts with one
of the eight directories that hold a nested manifest with a `[workspace]` table, and
whose `unresolved` contains `rust_module_ownership_unproved`. Their new destinations are
in the same directory, which the root file puts in the same layer (`tooling`, or
`fixture-inputs`), or are packages. So no existing row can change verdict in slice 1, and
no new deviation can arise. The artifact is a baseline, not a prediction of every changed
row. The slice 1 PR must run the check before and after and report it; it is blocked if
any row whose source is outside the eight nested roots differs in any field, or if
`deviates` (2) or `excepted` (5) changes.

Also new, outside proofs: a refused root's sites carry the new reason, and new members
give new #1271 sites (the Pyrefly driver's five `rust_path_uncaptured` rows).

**This repository.** All eight nested roots are disjoint, so the ratchet benefit is
unchanged. The root `Cargo.toml` has no `[workspace]` table and claims only its own
package. The two fixture workspaces that list members list only directories below
themselves, which no other root claims. No manifest has `package.workspace`. Every
target root is in its own package's `src/`, none of the eight is under the root package's
`src/`, and none is inside another. Of the ten nested packages with no `[workspace]`
table, six are members of those two fixture workspaces and become proved; four stay
unproved.

### Needs owner ruling

1. **The two slice 1 effects on outside rows.** From slice 1, a root-file `[[centralize]]`
   counts a nested workspace's Rust client calls and a root-file `declare_only_in` may
   name its members. For a nested workspace that becomes its own app, both end at slice 3.
   For one the root file absorbs, both stay: the root file governs it. **Recommendation:
   accept, and release slices 1 to 3 together.** Each step is correct for the rules in
   force and this repository has neither rule kind. Releasing together hides the interim
   only for workspaces that become apps. The alternative is one PR for slices 1 and 3,
   which removes that interim on main too and makes the first PR about twice as large.
   (Slice 2's effects on outside rows are answer 1 itself and need no new ruling.)
2. **Rules with no root file.** Ruling 3 lets a nested app carry its own rules file, and
   this draft still requires the root file: without it, check and explain fail
   `rules_not_found`, so a nested file alone governs nothing. **Recommendation: keep the
   root file required for now.** One entry point decides whether a checkout has rules, and
   the root file is also what absorbs. If the owner wants a nested file to stand alone, it
   is a small addition to slice 4: the root scope then has no layers and no policy.

### What the output looks like

For this repository after slice 7, `trellis rules check` and `trellis_rules_check` (until
then the root file's `tooling` layer absorbs the three workspaces and they are no apps):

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
scope's layers and the layers its app may use, and the scope's own policy.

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
| CLI `trellis rules check`, `rules for`, `rules diff` (also `--base-workspace`) | The same payloads. A diff reads each side's bundle once. |
| `patch` of `trellis_rules_diff` and the CLI | A patch that touches a nested rules file is `invalid_request: proposal_unsupported` from slice 4, and is applied from slice 6. No shape change. |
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
  and conform.
- **What must still be there after it**, checked by slice 1's tests and not only by the new
  record: the unknowns any proved crate keeps (`rust_export_name_set_unknown`, macros);
  every path through the Pyrefly driver's five `path` dependencies (`pyrefly`,
  `pyrefly_build`, `pyrefly_config`, `pyrefly_python`, `pyrefly_util`), whose target
  `vendor/` is fetched at build time and is not in the repository; and five new #1271
  structural sites from the driver's crate root, each `unknown` with `rust_path_uncaptured`.
  Slice 2 does not change these.
- The record (`docs/refactoring/0.2.x/rules-ratchet.json`) is rewritten from a Linux
  measurement at slice 1's merge, with the per-reason breakdown of the three directories in
  the PR. The estimate from #1560 is 330 to 350 in total.
- **Slices 2 to 6** change nothing here while the root file's `tooling` layer still
  absorbs the three workspaces.
- **Slice 7** moves the three directories from `tooling` to their own apps and files.
  `unlayeredFiles` must stay 0.
- The four `tests/fixtures/**` manifests and `tools/synthetic-cohorts/test/composition/Cargo.toml`
  that have `[workspace]` tables are in hidden layers. Slice 1 proves them and they stay
  absorbed.

## Alternatives considered

- **Proof only, no app** (the issue's first proposal). It fixes the count, but the nested
  code stays inside the outer app's layers, against rulings 2 to 4.
- **The nearest claiming root owns a package** (this note's second draft). Two roots can
  claim one package and give its files different editions; see builder decision 1.
- **Layers only in a nested file, with root policy reaching in** (the first draft). Answer
  5 asks for the whole grammar, and inheritance then needs a merge rule per key.
- **Treat a declared cross-workspace dependency as an external package.** It would amend
  #1265's "path dependencies are in-repo crates" and hide first-party code from the layer
  rules. Answer 1 asks for resolution.
- **A checkout-rooted path form (`//src/main.rs`) in a nested file**, for exceptions and
  source lists that reach outside. New grammar; the root file already names every path.
- **Detect apps inside a nested workspace as in a checkout.** Answer 2 says one app unless
  its rules file defines more.

## Staged implementation plan

Seven PRs, each mergeable alone, in this order, each with its own amendment so it can be
ratified alone. Slices 1 and 2 touch only the resolver; 3 to 6 only apps and rules.

### Slice 1: the resolver proves nested workspace roots

Amendment: [nested workspace roots](../amendments/rules/1569-nested-workspace-roots.md).
It turns on nothing of slice 2.

- `src/references/cargo_workspace.rs`: `Workspace::new` finds every workspace root of a
  source set, with or without a top-level manifest. It builds the checkout root's model
  first, unchanged, then tests each nested root for disjointness and appends the members
  of the ones that pass. `edition`, the `target` closure and
  `path_dependencies` read inherited values from the member's own root and join an
  inherited `path` to that root's directory. `set.roots`, `shared`, `discovered` and
  `absolute` stay set-wide. The `target` closure still binds within one workspace.
- `src/references/external.rs`: the inherited declaration is read with its root's
  directory (`source(entry, root_dir)`), and the inherited `ManifestEvidence` row names the
  member's own root manifest. `rust_declarations` lists the new members and the new
  unproved manifests.
- `src/rules/dependency_declarations.rs`, `src/rules/diff.rs`, `tools/rules-ratchet.py`:
  the CLI-only `nestedWorkspaceRoots` field, and a declaration's own nested root as a
  prerequisite of its pair in the rules diff and the ratchet.

Tests (unit tests beside the existing ones in `cargo_workspace.rs` and `external.rs`,
projection tests in `src/references/classification_tests.rs`, one rules test in
`src/rules/dependency_declarations_tests.rs`):

- **Proof.** A nested manifest with `[package]` and `[workspace]` proves its `src/main.rs`
  and `src/lib.rs`: `use std::...` is an external package, `mod a; use a::X;` resolves, and
  no site has `rust_module_ownership_unproved`. The same in a checkout with no top-level
  `Cargo.toml`. A nested virtual root proves its members and a member-to-member path
  dependency resolves. A nested manifest with no `[workspace]` table that no root claims is
  unproved.
- **Disjoint and proved.** The inner root lists nothing, and then excludes the member the
  outer root lists: the inner root's own package is proved and the member is the outer
  root's, with the outer edition.
- **Inherited edition.** A member with `edition.workspace = true` under a nested root with
  edition 2018 in a checkout whose root says 2015: its `use` paths are read as 2018.
- **Not disjoint, identical to main.** One fixture per row of the table under "Proofs
  withdrawn by this change" that is refused: both roots claim a member (with editions 2018
  and 2015, and a `[[bin]]`); the outer root lists the nested root's own package; the
  `clash` alias; `package.workspace` in both directions; one library file two packages
  name; a module that is a nested crate root; an ordinary module two crates reach; and two
  nested roots that claim one package, where neither is proved; and the two containment
  cases, `[lib] path = "../legacy/build.rs"` and `[lib] path = "../extras/lib.rs"`,
  where `legacy/helper.rs` and `extras/` stay unowned. Each asserts that every
  resolved reference, external package, #1271 site, edition proof and #1269 row equals
  main's, and that the refused root's own sites carry `rust_nested_workspace_overlap`.
- **Not roots.** A manifest with both `[workspace]` and `package.workspace` that the outer
  root lists, and an outer member below a nested manifest that does not parse: both proved
  as on main.
- **The invariant.** In a fixture with a proved nested root beside a root package, no file
  outside the nested root's directory has a crate root, module owner, binding, package or
  edition proof that differs from main. A nested member with `#[path = "../../src/x.rs"]`
  and an `include!` of an outer file gives two #1271 sites and leaves the outer file's
  owner and edition proof as on main.
- **Rule verdicts (expected changes).** An outer `src/client.rs` and a proved nested
  `inner/src/lib.rs` each call one endpoint through `reqwest`, under a root
  `[[centralize]]` rule with file owners: on main the outer row conforms; after the change
  it deviates with two owners, also in a check filtered to `src/client.rs`. A
  `declare_only_in` that names only a nested member is a `reference` error on main and
  valid after. The same two fixtures with a refused nested root are identical to main.
- **Set-wide guarantees.** A library and a binary of one nested package that name one
  file: no crate root. A retained non-member that names a proved nested root's file (the
  negative control): the file is still a crate root and its `mod` paths resolve, and it
  binds no package but `std`, has no #1271 site and no edition proof. The checkout's
  `src/lib.rs` is a crate root with no manifest at all.
- **No proof withdrawn.** The fixtures above are added in a first commit with the results
  main gives, and pass on the base commit. The second commit is the change. Its diff to
  those expectations may only add proofs under a proved nested root or change the unknown
  reason under a refused one; no expectation of a resolved reference, package, site or
  edition proof on main may change. On this repository, no reference that is resolved on
  the base commit becomes unknown. The PR reports unknown references by reason before
  and after, with the new #1271 rows counted separately.
- **Inherited path base.** A nested root's `[workspace.dependencies]` entry
  `util = { path = "util" }`, with a captured `util/` crate at the checkout root as well as
  under the nested root: the member's binding, its #1271 site and its conflict check all
  reach the nested one.
- **Inherited registry evidence.** A `workspace = true` registry dependency of a nested
  member carries two `ManifestEvidence` rows: the member's manifest and the nested root's
  `workspace.dependencies`.
- **#1271 across, names not.** A nested package with a `path` dependency on the outer
  package, direct and inherited: the structural site reaches the outer library root, and
  `use outer::X` is still unknown. An outer `workspace = true` path into the nested
  package keeps the site main gives, read from the outer root's directory. A build-table path entry gives a site.
- **#1269.** With `deny ... declarations = true` in the root file, a nested member that
  declares the package is a `$declarations` deviation; a `declare_only_in` that names it
  allows it; two members of one name in two workspaces are both allowed; an unparsable
  manifest a proved nested root lists is in `unprovedManifests`.
- **#1269 lost coverage.** A virtual nested root with a member that declares a denied
  package, directly and inherited: when only the root's TOML is corrupted, or the root is
  refused, the rules diff says `unconfirmed: unknown` in both directions and the ratchet
  says lost coverage. Removing the dependency with the root and the member still proved
  is `fixed`, also when a disjoint root above the member's own (`tools/Cargo.toml` above
  `tools/service/Cargo.toml`) is corrupted in the same change, when the root is deleted
  and when its `workspace` key is removed. `unprovedManifests` is in source-set and path
  order across workspaces.
- **Readings pinned.** A root that lists another root's virtual manifest (two nested
  roots: both refused; the checkout's root: the nested one refused, the checkout's proofs
  kept). A malformed checkout manifest, and one with an unreadable `[workspace]`: the
  nested root is still proved. A `tools` crate with `autobins = false` and
  `[lib] path = "code/lib.rs"` beside a workspace at `tools/src/service`: both proved. A
  drive-qualified `members` or `exclude` entry: refused, and the same entry in the
  checkout's root matches as on main. A refused root above a proved one: an unowned file
  under the proved root has the new reason and the proved crate resolves. A non-string
  `[lib] path`: that package is listed unproved and its siblings are proved.
- **This repository.** The three directories' unknown references by reason, before and
  after, in the PR; the Pyrefly driver keeps its five `rust_path_uncaptured` sites and the
  unknown paths through them. Then the ratchet record is rewritten from Linux.

### Slice 2: a declared dependency binds across workspaces

Amendment: [cross-workspace dependencies](../amendments/rules/1569-cross-workspace-dependencies.md).

- `src/references/cargo_workspace.rs`: the `target` closure looks the dependency's
  directory up among the proved packages of every workspace of the source set, and
  `Workspace::externs` returns the other workspace's library root.

Tests:

- The outer package depends on a nested workspace's package by `path`: `use nested::X`
  resolves to the nested library's item. The same from the nested package to the outer
  one, and between two sibling nested workspaces.
- `package = "..."` binds the key; `workspace = true` reads the declaring side's root and
  joins the path to that root's directory.
- A `pub(crate)` item is not visible through the name.
- A dependency on a directory with no manifest, on a nested package with no `[workspace]`
  table, and on a package whose library root two manifests
  name: each binds nothing, the path is unknown, no external package is reported, and the
  #1271 site is as in slice 1.
- With no declared dependency, a path that spells the other crate's name is unknown.
- **Outside rows (expected changes).** The outer `src/main.rs` calls `service::work()`
  through `service = { path = "inner" }`. Before, its `$layers` row into the nested
  library has the #1271 import only; after, it also has the call. With an access rule
  protecting a layer that holds the nested file, with that layer `production = false`,
  and with `within = "forbid_calls"` on a layer that holds both files, the call is a new
  instance of each, and an exact-pair exception covers it.
- **Alias collision.** The outer crate depends on its own member `dep-a` and on a nested
  workspace's `dep-b`, both with `[lib] name = "clash"`: `clash` still binds `dep-a`, as
  in slice 1, and the entry for `dep-b` binds nothing.
- A dependency on a package of a refused nested root binds nothing.

### Slice 3: a nested workspace is an app

Amendment: [nested workspace apps](../amendments/rules/1569-nested-workspace-apps.md).

- `src/references/cargo_workspace.rs` exposes the eligible nested roots; `src/apps.rs`
  `candidates` gives each `Outcome::App` and every other manifest under it `NotApp`.
- `src/rules/apps.rs`, `evaluate.rs`, `rules_for.rs`: the scope map. A file under a nested
  app's root gets the implicit layer `<root>` and never a root-file layer; the #783 table
  counts the root scope's apps. `rules for` finds a path's scope from the manifests at its
  ancestor directories, by keyed lookups, with no projection.
- The owner still computes the `AppPart` before it publishes (#1566). No shape change.

Tests (`src/apps.rs`, `src/rules/app_scope_tests.rs`, `src/architecture_read_apps_tests.rs`,
one MCP test):

- A root Cargo app and a nested workspace are two apps; the nested files are in layer
  `<root>`, counted under that app; a root file with no `app` key stays valid.
- A root-file pattern that matches into the nested root assigns nothing there.
- Eligibility follows the proof: a nested root that is not disjoint detects no app.
- A hidden layer that selects the nested manifest, and an authored app at or above its
  root, each leave no nested app. With a workspace inside it: the authored root absorbs
  both, and the hidden layer leaves the inner one a nested app of the root scope.
- A `package.json` and a member with a binary inside the nested workspace detect no app.
- A resolved reference from the outer app into the nested one (slice 2's fixture) is
  `unknown` with `cross_app` and does not fail the check.
- An axum route in the nested app and a `reqwest` call to it from the outer app are one
  `interfaces[]` pair and appear in `trellis_endpoints` under the `app` filter.
- **Root rules stop at the scope.** With a root `[[centralize]]` rule, a client call in a
  nested app is not an owner and the outer row conforms; with the nested workspace absorbed
  by a hidden layer it is an owner and the row deviates. A root `declare_only_in` that
  names a nested app's member is a `reference` error, and is valid when the workspace is
  absorbed. A root `$unassigned` count does not include the nested app's files.
- An outer file's #1271 import into the nested app, which is a row on main, is now a row
  between two apps; a root access rule that protects the outer file's layer still judges
  a nested #1271 import into it.
- `rules for` on a nested path answers without a whole-checkout projection (the existing
  counter of whole projections stays 0).

### Slice 4: nested rules files, layers and apps

Amendment: [nested rules files](../amendments/rules/1569-nested-rules-files.md), and the
MCP contract amendment of "Schema impact".

- `src/rules/parse.rs`: the bundle. After the root file, read each nested app's file from
  the outside in through the same bounded `SourceDir` read; parse it with the root file's
  parser; keep each declaration's file and local name; fold the bytes into one
  `content_hash`; `RuleError.path` is the file the error is in.
- Every reader takes the bundle: the lenient references read, rules preparation, the
  Architecture owner (core, `AppPart`, hash), `rules for`, and both sides of a diff.
- `src/rules/apps.rs`, `evaluate.rs`, `rules_for.rs`: nested `[layers]`, `[layer_policy]`,
  `[apps]` (15), `may_use` (17), reported-name collisions (18) and `$layers` exceptions
  (19).
- A key this slice does not yet evaluate (`external_policy`, a layer's `external`, `roles`,
  `rules`, `access_rules`, `centralize`, `interfaces`, `test_features`, `specifiers`) is a
  located `invalid_rules` error in the nested file that names slice 5. It is never ignored.
- `src/architecture_core/proposal.rs`, `src/rules/patch.rs`: a patch that touches a nested
  app's rules file is `invalid_request: proposal_unsupported`.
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
- **Apps.** One nested `[apps]` table with a narrower root: it is the scope's only app,
  and a file outside its root is in no app. Two tables: two apps with their own layers.
  A table with root `.` in a nested file with a workspace below it: the inner workspace is
  absorbed and its rules file is not read.
- **`may_use`.** Both files have a layer `shared`: a nested app's
  `may_use = { trellis = ["shared"] }` makes a resolved pair into the root's `shared`
  conform and a pair into another root layer deviate. A root-file app authored at a root
  that does not cover the nested workspace declares `may_use` of the nested app and one of
  its layers. With the root app authored at `.` instead, the nested workspace is absorbed,
  its file is not read, and its app name in `may_use` is a `reference` error. A key that
  matches a local app and another file's app is `ambiguity`; a root-file app named by a
  root-file key, which matches as local and as reported, is not.
- **Collisions.** A root-file layer named `<root>:<name>` like a nested layer is a located
  `ambiguity` error.
- **Exceptions.** A nested `$layers` exception excepts a nested pair. A deviating
  `may_use` pair from the nested app into the outer app is excepted from the root file and
  cannot be named from the nested file.
- A nested file under an absorbed workspace is not read, and `limitations` says so.
- **One bundle.** Editing only a nested file at an unchanged code pin changes `rulesHash`;
  a core and an `AppPart` kept for the old hash are not reused; the owner precomputes the
  new `AppPart` before it publishes.
- A patch that touches a nested rules file, alone and mixed with a source hunk, is
  `proposal_unsupported`.
- More than 64 nested files, or bytes over the configuration bound, is `too_large`; with
  errors in the root file and in two nested files, the root file's is reported.
- `trellis_rules_for` on a nested path carries `scope`; the frame test passes and the PR
  reports both frames before and after.

### Slice 5: the rest of the grammar in a nested file

Same amendment. One PR, or two if review asks: policies and access rules; then roles,
rules, centralize, wrappers, test features and specifiers.

Tests, one per row of the section table that this slice turns on, each with a root-file
counterpart that must not reach the nested scope:

- a nested deny list makes a nested source's edge a `$external` deviation, and the root
  file's deny list does not;
- a root-file access rule protecting a root layer judges a nested source that reaches it
  through a declared dependency; a root-file glob in `allow_only_from` allows it; the
  deviating pair is excepted from the root file;
- a nested rule protects a nested layer from an outer source: under `allow_only_from` the
  outer source deviates, the pair is excepted from the root file by the rule's reported
  ID, and a nested `forbid_from` glob cannot match it; a test site goes to `testOnly`;
- a `production = false` nested layer makes an outer production reference into it a
  `$non_production` deviation, excepted from the root file;
- a nested package selector judges only nested sources;
- a nested `[[rules]]` instance is reported as `<root>:<id>` and excepted by a nested
  exception;
- a nested `[[centralize]]` counts only nested owners; in a checkout whose only app is the
  nested one, a resource rule in the nested file alone still opens extraction;
- a nested `test_features` name turns a gated nested site into a test site and leaves an
  outer site with the same gate as production;
- a nested wrapper and a nested specifier apply to nested files only.

### Slice 6: proposals over nested rules files

Its own amendment to the #1376 proposed diff, written with the slice.

- `src/architecture_core/proposal.rs`, `src/rules/patch.rs`: a nested app's rules file is
  classified as rules, and its hunks are applied in memory to that file's captured text,
  as the root file's are. A patch that changes a manifest so that a nested app appears or
  disappears rebuilds the scope map for the proposed side.

Tests: a patch to a nested file alone changes the proposed side's verdicts; a mixed source
and nested-rules patch applies both; a patch that adds a nested file where none exists is
read; removing or renaming one is `proposal_unsupported`, as for the root file.

### Slice 7: Trellis's own nested apps (ruling 4)

- `.trellis/rules.toml`: remove `drivers/**` and `tools/metrics-oracle/**` from `tooling`.
- Add `drivers/rust-analyzer/.trellis/rules.toml`, `drivers/pyrefly/.trellis/rules.toml` and
  `tools/metrics-oracle/.trellis/rules.toml`, each with layers by import direction, drafted
  from the measured pairs and reviewed.
- Rewrite the ratchet record from a Linux measurement; `unlayeredFiles` stays 0.

Acceptance: `trellis rules check` on this repository lists the three apps with their own
layers, has no unassigned file and no new unexcepted deviation, and `trellis_endpoints`
still answers. The existing `rules` and `ratchet` lanes check it; no new test.

## Appendix: what lifting the disjointness limit would need

Proving a nested root that overlaps another root means deciding, for each kind of overlap,
which of Cargo's readings to report and which of main's proofs to withdraw. The design
review of PR #1580 catalogued these. None is in the design; this is the record for
whoever lifts the limit.

| Overlap | What Cargo does | What a rule would have to settle |
| --- | --- | --- |
| A package two roots claim inherits from both | The edition and each `workspace = true` dependency are read from whichever root the command starts at. | Compare the facts each consumer proves, not the text: 2018 and 2024 agree on uniform paths, 2015 and 2018 do not and can also change which binary root is discovered; two spellings of one `path` agree; a disputed `path` also changes the #1271 site and the #1269 row. |
| A twice-claimed member binds members of both roots | Two libraries of one `[lib] name` make the crate fail with `E0464` from both roots. | An existing alias gains a second target and its proof is lost, with nothing inherited and no shared file. |
| An outer root lists a nested root's own package | The outer workspace fails with "multiple workspace roots found in the same workspace"; the package reads its own tables. | Whether main's outer-member proof stands. |
| `package.workspace` names another root | Cargo fails unless that root lists the package. | Which root supplies inheritance. Main withholds only the edition proof. |
| One file is the target root of two crates | Both manifests are accepted; an extern name can compile in one crate and be `E0432` in the other. | Main's one-proved-target rule removes the root for both. The checkout's conventional `src/lib.rs` and `src/main.rs` stay roots. |
| A module gains a second reaching root, as a nested crate root or as an ordinary module of two crates | Both crates build; `crate::` paths compile in one and are `E0425` in the other. | Main's one-root-per-module rule stops resolving the module for both. |
| An unreadable manifest lies between a root and its member | Cargo builds from the outer root and fails from below. | Whether it blocks proof below it. Main says no. |

## Out of scope

- A nested package with no `[workspace]` table (answer 3).
- Implicit path-dependency members, custom target roots and `build.rs` crate roots: all as
  #1265 leaves them.
- Changing how the root workspace's own member apps are detected (#784).
- Semantic evidence for nested workspaces. The rust-analyzer producer runs on the root
  workspace only, so a nested app's references are native-only.
- Nested rules files for apps of other kinds (a nested `package.json` or `pyproject.toml`
  app outside any nested Cargo workspace).
- Rules edits, the proposal prompt and the browser's editing for nested files.
- Annotating a detected app with `may_use` without authoring it (decision 23).
- Any defense against a hostile nested rules file beyond the existing bounded,
  symlink-safe configuration read. It is same-user checkout configuration, like the root
  file (T00).
