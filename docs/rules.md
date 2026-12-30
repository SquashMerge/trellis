# Reviewed architecture rules

> **Amending this contract:** a new amendment goes in its own file under
> [`docs/amendments/`](amendments/README.md), linked from the rule it changes (#1388).
> Amendments made before #1388 stay where they are.

> **Summary (not part of the contract).** Contract for `.trellis/rules.toml` architecture rules and the check, explain and diff outputs. To write rules, see [Architecture rules guide](rules-guide.md).
> - Checks compare the live rules files with one pinned code snapshot. The CLI and MCP never edit rules.
> - Production deviations without a reviewed exception fail `trellis rules check`. Test-only ones and `unknown` don't, but `unknown` proves nothing.
> - Later amendments apply; they are linked at the rule or written into the page.
> - Text below that names an older MCP tool, such as `trellis_rules_check`, `trellis_references` or `trellis_endpoints`: those tools are removed in 0.3 ([#1744](amendments/mcp-readonly-pilot-contract/1744-remove-legacy-catalog.md)). The rows, verdicts and failures defined there still apply to `trellis_explore` and the CLI.
> The rules below win.

**Contents**
- [Start with reviewed layers](#start-with-reviewed-layers)
- [Amendment (#783): apps and per-app layers](#amendment-783-apps-and-per-app-layers)
- [Implementation notes (#784)](#implementation-notes-784)
- [Amendment (#794): authored apps](#amendment-794-authored-apps)
- [Amendment (#855): interface wrappers](#amendment-855-interface-wrappers)
- [External package policy](#external-package-policy)
- [Roles and constraints](#roles-and-constraints)
- [Path patterns](#path-patterns)
- [What a reference means](#what-a-reference-means)
- [Production and test evidence](#production-and-test-evidence)
- [Reviewed exceptions, not count baselines](#reviewed-exceptions-not-count-baselines)
- [One code snapshot, separately identified configuration](#one-code-snapshot-separately-identified-configuration)
- [CLI JSON](#cli-json)
- [Work bounds and located failures](#work-bounds-and-located-failures)
- [Public JSON payloads](#public-json-payloads)
- [Proposal workflow](#proposal-workflow)

Trellis checks human-reviewed architecture in the fixed checkout file
`.trellis/rules.toml`. Checks do not infer layers or write rules. The
[Architecture workbench](architecture-view.md#review-and-authoring) can author reviewed
exceptions and exact file assignments through an explicit diff preview and confirmation.
MCP and CLI rules operations remain read-only.
Layers select indexed **native file modules by path** and proved **external package
identities**. Package targets are not native modules or resolved library symbols. It exposes
read-only references, rule check/explain tools, a proposal prompt and
`trellis rules check --format json`. See the [MCP wire contract](mcp-readonly-pilot-contract.md)
for transport, attribution and limits.

## Start with reviewed layers

For copyable, validated starting points for seven common stacks, see
[Starter architecture templates](rules-starter-templates.md).

```toml
version = 1

# Cross-peer and shared-to-ordered references default to forbid.
# To allow either direction explicitly, add before the layer tables:
# [layer_policy]
# peers = "allow"
# shared_outbound = "allow"

[layers.web]
order = 1
paths = ["src/web/**"]

[layers.listeners]
order = 1
paths = ["src/listeners/**"]

[layers.service]
order = 2
paths = ["src/service/**"]

[layers.shared]
shared = true
paths = ["src/model.rs", "src/testing.rs"]
```

Cross-peer references and shared-to-ordered references are deviations by default.
Omitting `[layer_policy]` or either key is equivalent to setting that key to
`"forbid"`. Set `peers = "allow"` or `shared_outbound = "allow"` explicitly to
allow that direction. An exact reviewed exception can approve an individual pair
without changing its underlying deviation status.
*Amended by [#1267: `unassigned = "forbid"` makes unassigned production files deviations](amendments/rules/1267-unassigned-forbid.md): `unassigned = "forbid"` makes each production file in no layer a deviating `$unassigned` instance.*
*Amended by [#1376: `rules for`, what governs a path before an edit](amendments/rules/1376-rules-for.md): `trellis rules for` and `trellis_rules_for` give each path's layer, the layers it may and may not reference and the policy key that decides each, before the file exists.*

An integer `order` is explicit: lower means higher, equal integers are peers.
(#783: with two or more detected apps, `order` is compared only within an app.
See [Amendment (#783)](#amendment-783-apps-and-per-app-layers).)
Table order has no meaning. A layer has either `order` or `shared = true`, never
both. Path assignment uses the most specific matching patterns:

- An exact file path beats every glob.
- A glob is narrower only when its accepted valid path language is a proper subset
  of another glob's language, not when it has a longer prefix or fewer wildcards.
- Discard broader matches. If the remaining patterns all select one layer, use it.
  Equivalent or overlapping incomparable patterns in different layers produce a
  located ambiguity error. Repeated patterns within one layer deduplicate.

For example, `src/store/search/**` beats `src/store/**`, `src/?.rs` beats
`src/*.rs`, and `src/*??*` beats `src/*` on `src/ab`. By contrast,
`src/a*/b.rs` and `src/ab/*.rs` are incomparable on `src/ab/b.rs` and are
ambiguous across layers. A unique exact match wins even if broader globs tie.
Table/array order, layer names and layer `order` never break assignment ties.

Containment considers all valid paths, not only indexed files. Comparisons are
lazy, reused within a request, cancellable and charged to the existing bounded
work budget. Exhaustion fails atomically with `bounded_work`, never a guessed
winner or ambiguity. Unassigned files remain visible and unknown, not
automatically placed.
*Amended by [#1569: a nested Cargo workspace is an app](amendments/rules/1569-nested-workspace-apps.md): no layer assigns a file outside its rules file's scope; a nested app with no rules file is one implicit layer named by its root. (Proposed.)*
*Amended by [#1569: a nested app's own rules file](amendments/rules/1569-nested-rules-files.md): a nested app's `<root>/.trellis/rules.toml` assigns the files of its scope, with paths relative to its root and layers reported as `<root>:<name>`. (Proposed.)*

For an observed production structural reference pair:

| Direction | Result |
| --- | --- |
| Same layer | conforms |
| Ordered source to larger order (downward, including skipped levels) | conforms |
| Ordered source to smaller order (upward) | deviates |
| Different ordered layers with equal order | deviates unless `peers = "allow"` |
| Any source into shared, including shared into shared | conforms |
| Shared into ordered | deviates unless `shared_outbound = "allow"` |
| Unassigned endpoint or unresolved mapping/ownership | unknown |

(#783: a pair between layers that share no app is `unknown` with reason `cross_app`. See [Amendment (#783)](#amendment-783-apps-and-per-app-layers).)
*Amended by [#1268: `production = false` layers and `$non_production`](amendments/rules/1268-non-production-layers.md): a layer with `production = false` is one no production source outside such a layer may reach; each such reference is also a deviating `$non_production` instance, beside its `$layers` row.*

Conformance describes **that observed structural pair**, not the absence of hidden
semantic dependencies in a module. A stricter no-skipping rule is not implicit.

### Layer display hint

By the [owner's #391 ruling](https://github.com/SquashMerge/trellis/issues/391), a
layer may set an optional presentation hint for the browser Architecture view:

```toml
[layers.fixture-inputs]
order = 9
paths = ["tests/fixtures/**"]
display = "hidden" # "expanded" | "collapsed" | "hidden"
```

- `"expanded"` draws the band open on its module chips on first view.
- `"collapsed"` draws a summary band (header, count chips and one row of module chips
  coloured by metric, or a short stack in a shared box, #449) until the viewer opens it. This is the same as no `display` field.
- `"hidden"` leaves the band out of the diagram and lists it in the hidden-layer note under
  the drawing (`N hidden layers · M files · E production edges`), from which the viewer can show it.

**Developer tooling is hidden** ([owner ruling 2026-10-31](https://github.com/SquashMerge/trellis/issues/524)):
scripts, build helpers, examples and other tooling are not runtime architecture, so their
layer carries `display = "hidden"`. It then waits behind the same hidden-layer toggle as
the fixture layer instead of reading as the top of the stack:

```toml
[layers.tooling]
order = 1
display = "hidden"
paths = ["tools/**", "build.rs", "examples/**"]
```

**Application layers.** The browser's *application layers* are the layers that are not
hidden by default: neither authored `display = "hidden"` nor an unhinted test or fixture
layer. Unassigned files stay in. The Sequence start list (most complex methods) and the
Classes tab's availability count only production callables in application layers. Both
read the default production [workbench metrics population](metrics.md#workbench-population),
which already leaves out fixture roots, stored test callables and authored hidden layers, so
`tools/*.py` in a hidden tooling layer neither leads the start list nor earns the Classes
tab. A checkout's own production code in a class-catalog language still does (Rust since #452).

Any other `display` value, or a non-string, is a located `invalid_rules` schema error.
Without the field a band starts collapsed (#391 ruling). Every other layer is drawn,
including one with no cross-layer references: the full stack (#449).
Under the default production metrics population, a test or fixture layer **without**
a `display` field (#424: every file is under a fixture root or holds only stored test
callables) joins the hidden-layer note until **Include tests and fixtures** is on. An
authored `display` hint on such a layer always wins.
Assignment, verdicts, reference counts, exceptions and every check, explain,
references and MCP result are unchanged. The Architecture layer inventory carries
`layers[].display` (`null` when absent). Under the explicit #395 browser
[`workbench=true` metrics population](metrics.md#workbench-population), authored
`display="hidden"` also excludes that layer's files from default production heat.
Include tests and fixtures restores those contributions. This scoped heat rule does
not change stored roles or policy. Client-side expansion and collapsing do not change
metric population.
*Amended by [#1268: `production = false` layers and `$non_production`](amendments/rules/1268-non-production-layers.md): `display` stays presentation only; the policy key is `production = false`, which `display = "hidden"` does not imply.*
Rules edits preserve the field like any other authored text.

## Amendment (#783): apps and per-app layers

**Status: owner-ratified 2026-11-07 (#783).** This section records the
[owner's 2026-11-07 ruling](https://github.com/SquashMerge/trellis/issues/783) and the owner's
ruling on the drafted wording ([PR #792](https://github.com/SquashMerge/trellis/pull/792)).
Where a checkout has two or more apps, it wins over the single global `order` space above,
the direction table and the [proposal workflow](#proposal-workflow). A checkout with zero or
one app behaves exactly as above, so its rules file stays valid unchanged.

**Apps come only from build manifests (ruling 1).** Detection reads manifest bytes from the
same admitted snapshot as the code. It never reads live files or runs `cargo` or `npm`. An
app is one of:

- **A Cargo package with a binary target.** That is the root `Cargo.toml` package or a
  member of the root manifest's `[workspace]` (`members` globs expanded against the
  snapshot, `exclude` honoured). The package needs an explicit `[[bin]]` or one of Cargo's
  default `src/main.rs` / `src/bin/*.rs` targets, unless `autobins = false`. Its name is
  `package.name`. Its root is the manifest's directory. Its entries are its binary target
  names. A package with several binaries is one app, and a library-only member is not an
  app. A nested Cargo package that is not a workspace member is not detected.
  *Amended by [#1569: a nested Cargo workspace is an app](amendments/rules/1569-nested-workspace-apps.md): a nested workspace root detects one app for its whole workspace, with or without a binary, unless the file above absorbs it. (Proposed.)*
- **A `package.json`,** anywhere in the snapshot outside `node_modules/`. Its name is
  `name`, or the manifest's checkout-relative directory (`.` at the checkout root) when
  `name` is absent or not a nonblank string. Its root is the manifest's directory.
- **A Python project** (status: owner-ratified 2026-11-08 (#807)). That is a `pyproject.toml`,
  anywhere in the snapshot outside `node_modules/`, with a `[project]` table whose `name`
  is a nonblank string, or, without `[project]`, a Poetry `[tool.poetry]` table with one.
  Its name is that `name`. Its root is the manifest's directory. Its entries are the
  modules (the part before `:`) of its `[project.scripts]`, `[project.gui-scripts]` and
  `[tool.poetry.scripts]` targets, and may be empty. A `pyproject.toml` with neither table,
  such as a tool-only file, is not an app. Each file is judged alone: a uv
  `[tool.uv.workspace]` changes nothing, so a virtual workspace root is not an app, and a
  member, an excluded project and a project outside the workspace are each an app. Capture
  retains a nested `pyproject.toml` that sits above Python sources, as it does a nested
  `Cargo.toml` above Rust sources.
- **A runnable Maven or Gradle module** (status: owner-ratified 2026-11-10 (#854)). A
  `pom.xml` is a Maven app when its packaging is `war`, or `jar` (the default) with a
  declared main class: `maven-jar-plugin`'s manifest `mainClass`, `spring-boot-maven-plugin`,
  or `exec-maven-plugin`'s `mainClass`. A Gradle build file (`build.gradle` or
  `build.gradle.kts`) is a Gradle app when it applies the `application` plugin or sets
  `mainClass` or `mainClassName`. A library jar, an aggregator POM and a build without either
  is not an app. A multi-module build gives one app per runnable module: the modules are the
  POM `<modules>` and the root `settings.gradle` `include` list. Its root is the build file's
  directory, and its entries are the declared main classes. Capture retains a nested
  `pom.xml`, `build.gradle` and `build.gradle.kts` that sits above Java sources.

The app kinds are `cargo`, `npm`, `python`, `maven` and `gradle` (`python` owner-ratified
2026-11-08 (#807); `maven` and `gradle` owner-ratified 2026-11-10 (#854)).

This amendment adds no authored apps table. Authored apps, for checkouts that manifests
can't split, such as a Node backend and a JavaScript frontend in one package, are
[Amendment (#794)](#amendment-794-authored-apps): `[apps.<name>]` tables that override
detection under their roots.

The following detect no app:

- **A manifest whose path a hidden layer selects.** The path is assigned by the usual
  [path rules](#start-with-reviewed-layers), as if it were a file, and the assigned layer
  has `display = "hidden"`. This keeps tooling, test-harness and fixture manifests
  (`tools/x/package.json`, `tests/fixtures/**/Cargo.toml`) from becoming apps (#524).
- **A malformed or over-bound manifest.** It adds a `limitations` entry and is never an
  error, like other unproved manifests.

Detection shares the existing manifest byte and work bounds.

**App names.** A layer names an app by this exact, case-sensitive name. When two detected
apps share a name, neither can be named: naming it is a located `invalid_rules`
`ambiguity`. Both still appear in the app inventory. Because detection reads the code
snapshot, adding or removing a manifest can change which rules are valid, just as a second
source set can invalidate a portable exception.

**Each layer names its app (ruling 2).**

- **Ordered layers** use `app`, a nonblank string.
- **Shared layers** use `apps`, a nonempty array of nonblank strings. A shared layer serves
  the apps it lists. When `apps` is omitted, it serves every app.
- Either key on the other kind of layer is a located `invalid_rules` `schema` error, and so
  is a repeated name in `apps`.

```toml
[layers.entry]
app = "trellis"
order = 3
paths = ["src/main.rs", "src/http.rs", "src/http/**"]

[layers.shared]
apps = ["trellis"]
shared = true
paths = ["src/model.rs"]
```

| Detected apps | `app` and `apps` |
| --- | --- |
| None | Not allowed. Either key is a located `invalid_rules` `reference` (unknown app). All layers share one order space, as today. |
| Exactly one | Optional. A name given must be that app's (otherwise `reference`). An omitted `app` means that app. |
| Two or more | **Every ordered layer names its app,** including hidden tooling, test-harness and fixture layers. A missing `app` is a located `invalid_rules` `schema` error at the layer's table header. A shared layer may list `apps` or omit it to mean every app. An unknown name is a `reference` error. |

*Amended by [#1569: a nested Cargo workspace is an app](amendments/rules/1569-nested-workspace-apps.md): the table counts the apps of the rules file's own scope, so nested apps do not make a root file's layers name their app. (Proposed.)*

A layer's `app` is authoritative for its files in verdicts and views. Trellis does not check
that the layer's paths lie under the app's roots. Detection supplies the valid names, the
inventory and the grouping of unassigned files. An unassigned file belongs, for listing
only, to the app whose root contains it most specifically, or to no app. Unassigned files
are listed and never dropped. `unassignedFileCount` stays checkout-wide.

**`order` is compared only within an app (ruling 3).** Each app is its own order space.
Equal orders in two apps are not peers, and each app's numbering may restart at 1.
`[layer_policy]` stays checkout-wide and applies inside each app.

The direction table applies when the two layers **share an app**:

- for two ordered layers, the same app;
- for an ordered layer and a shared layer, the shared layer serves that app;
- for two shared layers, they serve a common app.

So references into a shared layer from an app it serves conform. References out of a shared
layer into an ordered layer of an app it serves follow `shared_outbound`, as today.

**References between apps are interface evidence (ruling 4), not `$layers` deviations.**
This adds a row to the direction table:

| Direction | Result |
| --- | --- |
| Source and destination layers that share no app | unknown, with reason `cross_app` |

(#1131: unless one app declares `may_use` of the other's layers; see
[Amendment (#1131)](#amendment-1131-import-specifier-mappings-and-declared-cross-app-use).)

`cross_app` joins `layer_unassigned` in the instance's `unresolved` reasons. Such a pair is
never counted as a deviation and never fails `trellis rules check`. It stays `unknown` until
[#686](https://github.com/SquashMerge/trellis/issues/686) measures interfaces between apps.
A later amendment then decides how a matched interface reports. The
[implementation notes (#784)](#implementation-notes-784) give the per-app counts that
`trellis rules check` prints.
*Amended by [#1268: `production = false` layers and `$non_production`](amendments/rules/1268-non-production-layers.md#ruling-4-scope): ruling 4 governs `$layers` order only; an access rule, `$non_production` included, may deviate on a cross-app pair, which stays `unknown` with `cross_app` under `$layers`.*

The `rules:v2` instance shape is unchanged. Production and test rows, exact counts,
evidence and sampling are unchanged.

**Unchanged:**

- Tooling, test harnesses and fixtures stay hidden layers (#524), not apps. In a checkout
  with two or more apps, each names the app it belongs to. Assign fixtures to the app whose
  tests consume them.
- Exceptions stay per file pair, with the [portable form](#reviewed-exceptions-not-count-baselines)
  and matching unchanged. A cross-app pair is not a deviation, so it needs no exception; an
  exception that matches one keeps its `unknown` status and `excepted=true`, as for any
  instance.
- `$external` is unchanged.

**Worked example: Trellis itself.** [#784](https://github.com/SquashMerge/trellis/issues/784)
adds a one-file `web/package.json` (`{"name":"trellis-web","private":true}`). Before that,
`web/` has no manifest and detection finds one app.

With the rules below, the detected apps are:

- **`trellis`**: Cargo, root `.`, entries `trellis` (`src/main.rs`) and
  `trellis-producer-stub`;
- **`trellis-web`**: npm, root `web`.

The other manifests (`tools/**/package.json`, `tools/metrics-oracle/Cargo.toml`,
`tests/browser/package.json`, `tests/mcp/package.json` and every `tests/fixtures/**`
manifest) fall in hidden layers, so they detect no app. Path lists are shortened here; the
real file keeps today's lists.

```toml
version = 1

[layer_policy]
peers = "forbid"
shared_outbound = "forbid"

# --- app "trellis-web" (web/package.json). Its numbering restarts at 1.
[layers.web-tests]
app = "trellis-web"
display = "hidden"
order = 1
paths = ["tests/browser/**", "tests/*-ui.test.cjs"]

[layers.web-shell]
app = "trellis-web"
order = 2
paths = ["web/app.js", "web/shell.js"]

[layers.web-views]
app = "trellis-web"
order = 3
paths = ["web/architecture.js", "web/classes.js", "web/files.js", "web/sequence.js",
         "web/treemap.js", "web/*-pele.js", "web/navigation.js", "web/metric-heat.js",
         "web/viewer-metrics.js"]

[layers.web-vendor]
apps = ["trellis-web"]
shared = true
paths = ["web/vendor/**"]

# --- app "trellis" (root Cargo.toml). Orders compare only with other "trellis" layers.
# Fixtures, the test harness and tooling are hidden layers of this app, placed above the
# runtime layers so their references into the daemon are checked as downward.
[layers.fixture-inputs]
app = "trellis"
display = "hidden"
order = 0
paths = ["tests/fixtures/**", "tools/synthetic-cohorts/templates/**"]

[layers.tests]
app = "trellis"
display = "hidden"
order = 1
paths = ["tests/**"]

[layers.tooling]
app = "trellis"
display = "hidden"
order = 2
paths = ["tools/**", "src/bin/**", "build.rs", "examples/**"]

[layers.entry]
app = "trellis"
order = 3
paths = ["src/main.rs", "src/auth.rs", "src/http.rs", "src/http/**", "src/daemon/**", "src/mcp/**"]

[layers.query]
app = "trellis"
order = 4
paths = ["src/navigation.rs", "src/references.rs", "src/references/**", "src/rules.rs", "src/rules/**"]

[layers.indexing]
app = "trellis"
order = 5
paths = ["src/indexer.rs", "src/index_coordinator.rs", "src/index_coordinator/**", "src/producer/**"]

[layers.storage]
app = "trellis"
order = 6
paths = ["src/store.rs", "src/store/**", "src/search_vectors.rs"]

[layers.shared]
apps = ["trellis"]
shared = true
paths = ["src/model.rs", "src/testing.rs", "src/lib.rs"]
```

What the example shows:

- `web/app.js` → `web/architecture.js` is checked against the `trellis-web` order only.
- `web-views` and `entry` both have order 3, but they are in different apps, so they are
  not peers.
- A reference from `src/bin/**` (tooling) into `src/store.rs` (storage) is an ordinary
  checked `$layers` edge inside the `trellis` app: downward, so it conforms.
- `tests/browser/**` and `tests/*-ui.test.cjs` beat the broader `tests/**`, so the web tests
  belong to `trellis-web`. `tests/mcp/**` stays in `tests` (`trellis`).
- A reference between a `trellis-web` layer and a `trellis` layer (both non-shared) is
  `unknown`/`cross_app`: interface evidence for #686, not a deviation.

## Implementation notes (#784)

**Status: proposed (owner-delegated, run 803).** This section records how
[#784](https://github.com/SquashMerge/trellis/issues/784) implements
[Amendment (#783)](#amendment-783-apps-and-per-app-layers). It adds no rule beyond the
amendment. Where the two differ in detail, this section is the exact behaviour.

**App kinds.** An app's `kind` is `cargo`, `npm`, `python`, `maven` or `gradle`. `python` is
a ratified app kind (owner ruling 2026-11-08), detected from `pyproject.toml` since
[#807](https://github.com/SquashMerge/trellis/issues/807). `maven` and `gradle` are ratified
app kinds (owner ruling 2026-11-10), detected from `pom.xml` and Gradle build files since
[#854](https://github.com/SquashMerge/trellis/issues/854).

**Captured manifests.** Detection reads only manifest bytes the indexer captured with the
code snapshot, and never the live files. The snapshot retains every present `package.json`
and `Cargo.toml` at any depth, outside `node_modules/`, under the existing byte bounds. It
retains the root `pyproject.toml` and each nested `pyproject.toml` that sits above a captured
Python source (#807), under the same bounds. It retains the root `pom.xml`, `build.gradle`,
`build.gradle.kts`, `settings.gradle` and `settings.gradle.kts`, and each nested `pom.xml`,
`build.gradle` and `build.gradle.kts` that sits above a captured Java source (#854). The
per-manifest size bound applies to the root manifests only; a nested manifest counts toward
the total bound. A manifest that is absent from the snapshot is not an app and is not unread.

**Outcome table.** Every captured manifest gets exactly one outcome:

| Manifest | Outcome |
| --- | --- |
| Any path with a `node_modules` component | not listed |
| Absent (no captured bytes) | no app |
| Root `Cargo.toml`: invalid TOML or over the size bound | unread |
| Root `Cargo.toml` with `[workspace]` and no `[package]` | no app; its members are still detected |
| `Cargo.toml` with `[package]` but no string `package.name`, or a `[[bin]]` without a string `name` | unread |
| `Cargo.toml` with `[package]` and no binary entries (library only) | no app |
| `Cargo.toml` with `[package]` and at least one binary entry | app (`cargo`) |
| Workspace member `Cargo.toml`: invalid TOML or over the size bound | unread |
| Workspace member `Cargo.toml` without `[package]` | no app |
| Nested `Cargo.toml` that is not a workspace member | no app; never parsed for identity |
| `package.json` that is not a JSON object, or is over the size bound | unread |
| `package.json` that is a JSON object | app (`npm`) |
| `pyproject.toml`: invalid TOML, over the size bound, `project` or `tool` or `tool.poetry` not a table, a scripts table or target of the wrong type, or a `[project.scripts]` or `[project.gui-scripts]` target that is not a `module:attr` string | unread |
| `pyproject.toml` with neither `[project]` nor a `[tool.poetry]` that has `name` | no app |
| `pyproject.toml` whose `[project].name` (or, without `[project]`, `[tool.poetry].name`) is not a nonblank string | unread |
| `pyproject.toml` with `[project]` or a named `[tool.poetry]` | app (`python`) |
| `pom.xml` that is not well-formed XML in the reader's subset (a DOCTYPE, an unknown entity, an unclosed or mismatched element), not UTF-8, over the size bound, not a `<project>`, or without a nonblank `artifactId` | unread |
| `pom.xml` below a present `pom.xml` whose `<modules>` chain does not list its directory | no app; never parsed |
| `pom.xml` with packaging `pom`, a packaging other than `jar` or `war`, or `jar` with no declared main class | no app; its `<modules>` are still followed |
| `pom.xml` with packaging `war`, or `jar` with a declared main class | app (`maven`) |
| Root `settings.gradle` or `settings.gradle.kts` | no app; unread when not UTF-8, over the size bound, or with an unterminated string or comment or unbalanced brackets |
| Gradle build file that the root settings do not include, below the root, when root settings exist; or below another present build file when they do not | no app; never parsed |
| Gradle build file that is not UTF-8, over the size bound, or has an unterminated string or comment or unbalanced brackets | unread |
| Gradle build file without the `application` plugin, `mainClass` or `mainClassName` | no app |
| Gradle build file with the `application` plugin, `mainClass` or `mainClassName` | app (`gradle`) |

*Amended by [#1569: a nested Cargo workspace is an app](amendments/rules/1569-nested-workspace-apps.md): a nested `Cargo.toml` that the reference proof proves as a nested workspace root is an app (`cargo`); no other manifest under it detects one. (Proposed.)*

An unread manifest detects no app. A manifest that a hidden layer selects (see
[Amendment (#783)](#amendment-783-apps-and-per-app-layers)) is neither an app nor unread.

**Defaults.**

- **Workspace members** come from the root manifest's `[workspace].members` and `exclude`,
  matched as globs whose `*` does not cross `/`, against the directories of the captured
  nested `Cargo.toml` files. `exclude` wins. A member is parsed only when it is captured.
- **Cargo entries** are the explicit `[[bin]].name` values. Unless `package.autobins` is
  `false`, they also include `package.name` when `<root>/src/main.rs` is a snapshot
  document, and the file stem of each `<root>/src/bin/*.rs` that no `[[bin]].path` names.
  Entries are sorted and deduplicated.
- **npm** name is `name` when it is a nonblank string, otherwise the manifest's directory
  (`.` at the checkout root). Its entries are empty.
- **Python** name is `[project].name`, or `[tool.poetry].name` without `[project]`. Its
  entries are the modules (the text before `:`, trimmed) of the `[project.scripts]`,
  `[project.gui-scripts]` and `[tool.poetry.scripts]` targets. A `[project]` script target
  must be a `module:attr` string with both sides nonblank; anything else, including a table,
  makes the manifest unread. Only `[tool.poetry.scripts]` accepts a table target: it uses
  its `callable`, and one without `callable` (a file script) adds nothing. Entries are sorted
  and deduplicated, and may be empty. A uv `[tool.uv.workspace]` changes nothing: each
  `pyproject.toml` is judged alone.
- **Maven** modules: a present `pom.xml` with no present `pom.xml` in an ancestor directory
  is judged alone. Each judged POM's `<module>` values, resolved against its directory (a
  trailing `/pom.xml` dropped; a path leaving the checkout ignored), name further judged POMs.
  The POM is read only as XML text: no parent POM, profile, `pluginManagement` entry or
  property inheritance is read. A Maven app's name is its `artifactId`, with no fallback to
  a parent's. Its entries are the nonblank main classes the three plugins declare (in their
  `configuration` or an execution's), with a whole-value `${name}` resolved from the POM's own
  `<properties>`; `spring-boot-maven-plugin` alone declares a main class it finds itself, so
  its app may have no entries.
- **Gradle** projects: the root build file, and each build file whose directory is a project
  that a literal `include` of the root `settings.gradle` or `settings.gradle.kts` names
  (`:lib:core` is `lib/core`). Without root settings, each build file with no present build
  file in an ancestor directory is judged alone. Build scripts are code: they are scanned as
  tokens, never run, so `application` is recognised only as `id 'application'`,
  `id("application")` or a bare `application` in `plugins {}`, or as `apply plugin:
  'application'` / `apply(plugin = "application")`, and `mainClass`/`mainClassName` only as
  an assignment, `.set(…)` or a Groovy call with a value. The name is Gradle's project name:
  the root's literal `rootProject.name`, else `.`; an included project's last path segment;
  a standalone nested project's directory name. Entries are the literal (uninterpolated)
  main classes assigned.
- **Roots** are the manifest's directory. `.` contains every path, and a path belongs to
  the app with the most specific containing root.

**Unread manifests.** When `n` manifests are unread, the check output adds the limitation
"`n` build manifest(s) could not be read for app detection (malformed or over the size
bound); they detect no app." Over the work bound, detection fails `bounded_work`.

**`apps` and `noApp` in check output.** `trellis rules check --format json` and the MCP
`trellis_rules_check` payload gain:

```text
apps:[{name,source,manifest,counts:Counts}]   # one entry per app of the inventory (#794)
noApp:{counts:Counts}
```

(#794: `source` is `manifest` or `override`, `manifest` is null for an authored app, and the
inventory lists authored apps by name before the detected apps in manifest-path order. See
[Amendment (#794)](#amendment-794-authored-apps).)

Both count production instances only. `trellis_rules_explain` carries neither field. With no
detected app, `apps` is empty and every instance is under `noApp`.

**The `bucket` rule.** Each production instance is given to at most one app:

- A `$layers` instance with both a source and a destination layer goes to the single app
  those two layers have in common. It goes to no app when they share none (`cross_app`) or
  share more than one.
- Any other instance (a `$layers` instance with an unassigned end, `$external`, or a
  declaration rule) is attributed by its own file. The file's layer decides when that layer
  names exactly one app; otherwise the app whose root most specifically contains the file
  decides. For these instances the layer is the source layer when it is set, otherwise the
  target file's assigned layer.

A file in a single-app layer counts under that app even when it lies outside that app's
root. Instances in no app are exactly the `cross_app` instances, instances between layers
that share more than one app, instances attributed by a file that is in no single-app layer
and outside every app root, and every instance when no app is detected.

A deviation that involves a shared layer has exactly one common app, because only shared to
ordered can deviate. So `Σ apps[].counts + noApp.counts = counts`, field by field. A
`cross_app` instance stays in `counts.unknown` and in `noApp.counts.unknown`; it is dropped
from the Architecture summary's layer edges.

**Single-app output.** With exactly one detected app, `apps[0].counts` equals `counts` only
when no row's own file is unassigned and outside the app's root. Such rows count under
`noApp`. So a single-app checkout whose app root is a subdirectory, and which has unassigned
files outside that root, reports part of its CLI and MCP per-app output under `noApp`.

**Validation order.** Layers are validated in name order and the first error wins:

- With no detected app, any `app` or `apps` key is a `reference` error.
- With one app, a name that is not that app is a `reference` error.
- With two or more apps, an ordered layer without `app` is a `schema` error at the layer's
  table header. A name matching no app is a `reference` error. A name matching two or more
  apps is an `ambiguity` error that names both manifests.

**Limitation.** App detection reads manifests only. A checkout that one manifest cannot
split, such as a Node backend and a JavaScript frontend in a single `package.json`, is one
detected app; [Amendment (#794)](#amendment-794-authored-apps) lets the rules file author the
split. Trellis's own `web/package.json` makes its web files a second app.

## Amendment (#794): authored apps

**Status: owner-ratified 2026-11-08 ([#794](https://github.com/SquashMerge/trellis/issues/794)).**
This section records the owner's 2026-11-08 rulings on #794: D1–D6 and D8 accepted as
recommended ([ruling](https://github.com/SquashMerge/trellis/issues/794#issuecomment-6730859881)),
and D7 superseded by the rename and widening of the proposal prompt
([ruling](https://github.com/SquashMerge/trellis/issues/794#issuecomment-6730845360)). It
adds authored apps to [Amendment (#783)](#amendment-783-apps-and-per-app-layers) and the
[implementation notes (#784)](#implementation-notes-784). A rules file without `apps`
behaves exactly as under those sections.

**Authored apps (D1, D5).** `apps` is the eighth closed top-level key: a map of
`[apps.<name>]` tables, like `[layers.<name>]`. The table key is the app's name: nonblank and
case-sensitive, the name layers use in `app` and `apps`. The TOML parser rejects a repeated
table. Each table has exactly one key (#1131 adds an optional `may_use`; see
[Amendment (#1131)](#amendment-1131-import-specifier-mappings-and-declared-cross-app-use)):

| Key | Rule |
| --- | --- |
| `roots` | Required. A nonempty array of distinct strings. Each is `.` (the whole checkout) or a literal checkout-relative directory: no leading or trailing `/`, no empty, `.` or `..` component, no glob character (`*`, `?`, `[`, `]`, `{`, `}`, `!`), backslash, colon or NUL. |

`kind`, `language`, `entries` and every other key are unknown keys, so a located `schema`
error. An authored app has no manifest. On the wire its `kind` and `manifest` are null and
its `entries` empty; `languages` is measured from its files, as for any app.

```toml
# One root package.json holds a Node backend and a JavaScript front end.
[apps.backend]
roots = ["."]

[apps.web]
roots = ["client", "shared/ui"]
```

**Shadowing and precedence (D2, D3).** The effective inventory is computed in this order:

1. every manifest's outcome, as in the [implementation notes (#784)](#implementation-notes-784);
2. a manifest that a hidden layer selects detects no app, as before;
3. **shadowing:** a detected app is dropped when its root equals, or lies under, any
   authored root;
4. **union:** the authored apps, in name order, then the surviving detected apps, in
   manifest-path order.

An authored app always wins over detection inside its roots. Detection outside every
authored root is untouched. A file belongs, for listing and for the `bucket` rule, to the
app whose root contains it most specifically, over every root of every app, authored or
detected; on a tie the earlier app in the inventory wins. Authored roots may nest (`.` and
`client`), so the most specific wins. One root in two authored apps is an error.

| Intent | Expressed as | Result |
| --- | --- | --- |
| Split one manifest (a backend and a front end, a server and a CLI) | `[apps.backend] roots=["."]` and `[apps.web] roots=["client"]` | The root manifest's app is shadowed. Files under `client/` go to `web`, every other file to `backend`. |
| Merge a workspace's members | `[apps.platform] roots=["crates"]` | Every member under `crates/` is shadowed; one app remains. |
| Add an app with no manifest (a front end inside a Rust crate) | `[apps.ui] roots=["ui"]` | The crate's detected app survives; `ui/` files go to `ui`. |
| Rename a detected app | `[apps.good-name] roots=["<the detected root>"]` | The equal root shadows it. |
| Drop a manifest that is not an app | a hidden layer that selects the manifest | Unchanged from #783. |

**Layers.** `app` and `apps` resolve against the effective inventory. The table of zero, one
or two or more apps in [Amendment (#783)](#amendment-783-apps-and-per-app-layers) counts
effective apps. Order is compared per app, and the direction table, `cross_app`, the
`bucket` rule and `Σ apps[].counts + noApp.counts = counts` are unchanged. A layer's `app`
stays authoritative over roots. A detected app that an authored root shadows can no longer
be named.

**Validation (D3, D4, D6).** Each error is a located `invalid_rules`. The file is parsed
first; then, against the same admitted snapshot as detection, the authored apps are checked
in name order, each app's roots before its name, and the first error wins. Layer `app` and
`apps` are then checked against the effective inventory as in #784.

| Condition | `kind` | Location |
| --- | --- | --- |
| Missing `roots`, a blank app name, or an unknown key | `schema` | the table, or the unknown key |
| `roots = []`, a non-string root, an invalid root (including one outside the checkout, such as `../x` or `/x`), or a root repeated in one app | `schema` | the list or the root |
| More than 1024 apps (`too_large`, like the other named collections) or more than 1024 roots in one app | `too_large` | the file, or the first root over the limit |
| The same root in two authored apps | `ambiguity` | its second occurrence, in name order |
| A root with no indexed document under it (D6) | `reference` | the root |
| An authored name equal to the name of a detected app that survives shadowing (D4) | `ambiguity` | the authored table; the message names the manifest |

Detected apps that share a name keep the #783 rule: they are an error only when a layer
names them, and authoring an app at their roots is the fix. Because root validity reads the
snapshot, adding or removing a directory can change which rules are valid, as manifests
already do.

**Output.** The rules check `apps[]` entry is `{name, source, manifest, counts}`, with
`source` `manifest` or `override` and `manifest` null for an authored app. It keeps one entry
per inventory item, in inventory order. The Architecture summary's `apps[]` carries
`source`, `kind` (null), `manifest` (null), `roots` (as authored, possibly several) and
`entries` (empty) for an authored app. Interfaces are extracted when detected and authored
apps together number two or more, and their ends resolve through the effective apps, so an
authored split of one manifest has interfaces between its apps.

**Edits.** Rules edits (exception preview and apply, file assignment) keep `[apps]` tables
byte for byte, like other authored text.
*Amended by [#1569: a nested app's own rules file](amendments/rules/1569-nested-rules-files.md): `[apps]` tables in a nested rules file replace the detected nested app, with roots relative to its root. (Proposed.)*

**Proposal prompt (D7 superseded).** The MCP prompt is renamed `trellis_propose_rules`
(formerly `trellis_propose_layers`) and covers the whole rules file. It lists the effective
apps, authored first, and explains how to author `[apps.<name>]` tables, so the agent may
draft them for review. It keeps authored tables as written unless the evidence shows they
are wrong. See [MCP Amendment (#794)](mcp-readonly-pilot-contract.md#amendment-794-authored-apps-and-the-trellis_propose_rules-prompt).

**Worked example: mimir (acceptance).** mimir has a Python service (`pyproject.toml`,
`mimir-agent`) and a Vite front end (`package.json`, `mimir-frontend`) whose manifests both
sit at the checkout root, and a Python plugin in `plugins/cultivate`. Detection alone gives
two apps with root `.`, so every file outside the plugin, including the front end's, goes to
whichever root manifest sorts first. The authored override expresses the real layout:

```toml
[apps.mimir-agent]
roots = ["."]

[apps.mimir-frontend]
roots = ["frontend"]

[apps.mimir-cultivate]
roots = ["plugins/cultivate"]
```

The root `.` shadows every detected app, so the plugin is authored too (keeping its
detected name is allowed, because its detected app is shadowed). Files under `frontend/` go
to `mimir-frontend`, files under `plugins/cultivate/` to `mimir-cultivate`, and every other
file to `mimir-agent`.

## Amendment (#855): interface wrappers

**Status: owner-ratified 2026-11-10 ([#855](https://github.com/SquashMerge/trellis/issues/855)).**
The owner ruled that JavaScript and TypeScript request wrappers for HTTP interface evidence are
configured in this file. They are not configured in each client's `package.json`.

`[interfaces]` is an optional top-level table, and `wrappers` is its only key. Each
`[[interfaces.wrappers]]` entry has these keys:

- `callee` (required): an identifier or `object.property`;
- `method`: `"options"` (the default) or `"argument"`;
- `at`: 1 to 8, with a default of 1;
- `prefix`: a rooted literal with no query, fragment or pattern;
- `root`: a directory, following the `[apps]` root rules, with a default of `.`;
- `app`: the name of one app of the effective inventory, the same inventory `check` uses.
  The wrapper applies to the files assigned to that app (owner ruling 2026-11-10).

`root` and `app` are exclusive. Each of these is a located `invalid_rules` error: any other key,
any invalid value, both `root` and `app`, the same `callee` twice for one scope, and more than 64
entries. An `app` that names no app, or a name that several apps share, is a located
`reference` or `ambiguity` error when the apps are resolved, like a layer's `app`. Wrappers only shape interface evidence. They
never change a rule verdict, a count or an app. The reading rules are in
[architecture-view.md](architecture-view.md#apps-and-http-interfaces-data-and-extraction-784-788).
*Amended by [#1569: a nested app's own rules file](amendments/rules/1569-nested-rules-files.md): wrappers of a nested rules file shape the client calls of its scope. (Proposed.)*

### Amendment (#988): test features

**Status: owner ruling 2026-11-14 ([#988](https://github.com/SquashMerge/trellis/issues/988)),
recorded in [Decision 0011](semantic-evidence/decisions/0011-test-production-declaration-role.md).**

`test_features` is an optional top-level key, the tenth: a list of Cargo feature names that
gate test support in this checkout.

```toml
test_features = ["test-support"]
```

A Rust reference site whose role is production is reported as test when one of these holds
for the site or for syntax enclosing it:

- it carries the outer attribute `#[cfg(feature = "<name>")]`;
- it carries the outer attribute `#[cfg(any(test, feature = "<name>"))]`, with the two
  operands in either order;
- its file, inline module or block starts with the inner attribute
  `#![cfg(feature = "<name>")]` or `#![cfg(any(test, feature = "<name>"))]`.

The gate's whole condition must be one of those two forms. Whitespace between tokens is
ignored, and the name is the string literal's exact value, so `feature = "test support"` or
`" test-support"` does not match `test-support`. A literal with an escape, a raw literal and
an attribute with a comment inside are not interpreted. These do not match: `not(...)`;
`all(...)`, although such code also needs the feature; an `any` with any other or further
operand, because that code is also built without the feature; and `cfg_attr`. A `mod` item's
own gate does not reach a file it declares.

Each name is 1 to 64 bytes of ASCII letters, digits, `_`, `-`, `+` and `.`, and starts with
a letter, a digit or `_`. A value that is not a list of such names, a
repeated name and more than 64 names are each a located `invalid_rules` error.

The key applies to the whole checkout, not to one app: a file's app is itself computed from
the references the key shapes. It changes reference-site roles at read time only, for
`trellis_references` and for the rules check, explain, view and details that read them. A
references read uses the key from the checkout's current rules file; a missing or invalid
file names no feature for it. Declaration roles, `callerRole`, find, search, metrics and the
treemap do not change, and nothing is re-indexed when the key changes. A rules file without the key behaves exactly
as before.
*Amended by [#1569: a nested app's own rules file](amendments/rules/1569-nested-rules-files.md): the key applies to the files of its rules file's scope, not to the whole checkout. (Proposed.)*

### Amendment (#1131): import specifier mappings and declared cross-app use

**Status: owner ruling 2026-11-27 on [#1131](https://github.com/SquashMerge/trellis/issues/1131)
(options R2 and K1), for ratification.** A build tool can resolve an import specifier that no
manifest or `tsconfig.json` declares, such as an esbuild plugin's virtual namespace. Such
imports were unresolved, so the direction between the two apps they join was never checked.
This amendment lets the rules file map such specifiers to files, and lets an app declare which
layers of another app it may use.

**`specifiers` (R2)** is an optional top-level key, the eleventh: an array of tables.

```toml
[[specifiers]]
prefix = "trellis-web:"
dir = "web"
suffix = ".js"
exact = { pele = "web/vendor/pele-1.10.0-trellis.2.js" }
```

| Key | Rule |
| --- | --- |
| `prefix` | Required. 1 to 256 characters with no whitespace, control character or backslash, not starting with `.` or `/`. No prefix may start another entry's prefix (`ambiguity`), so at most one entry owns a specifier. |
| `dir` | Optional. `.` (the checkout) or a literal checkout-relative directory, as an `[apps]` root. |
| `suffix` | Optional, only with `dir`. 1 to 256 characters with no `/`, whitespace, control character or backslash. |
| `exact` | Optional. A nonempty table of at most 1,024 names (each like `prefix`, without its start rule) to literal checkout-relative file paths. |

An entry has `dir` or `exact`, or both. More than 64 entries is `too_large`; every other
violation, and any other key, is a located `schema` error.

A JavaScript or TypeScript import, re-export or `import x = require(...)` whose specifier
starts with a mapping's `prefix` resolves through that mapping, before `paths`, `baseUrl`,
workspace packages and package labels; the rest of the specifier is the *name*. An `exact`
name gives its file. Otherwise, with `dir`, the file is `dir/<name><suffix>`; a name that is
empty, has a backslash or NUL, or leaves `dir` maps nothing. The path is literal: no extension
or `index` candidates are tried. The import then targets that file's module, as a relative
import does, and exports are followed as for any module. A mapping owns every specifier under
its prefix: a name it maps nothing for is unresolved with `javascript_specifier_unmapped`, a
mapped path that is no indexed script with `javascript_specifier_not_indexed`, and neither
falls back to a package label. A mapping may name a file that is no script (a stylesheet a
plugin reads, for example); that import stays unresolved with the second reason, which records
where it goes.

Mappings change reference resolution, so they reach every read that resolves references:
`trellis_references` and the rules check, explain, view and details. A build uses the
mappings of the rules file it is built with; a read that does not load the rules takes them
from the checkout's current file, and a missing or invalid file maps nothing. They never
change the semantic producer's project configuration (the generated or checkout
`tsconfig.json`); they are not captured with the revision, and nothing is re-indexed when they
change. A rules file without the key behaves exactly as before.

**`may_use` (K1)** is a second, optional key of an authored `[apps.<name>]` table: a table
from the name of another app to a nonempty list of distinct layer names of that app.

```toml
[apps.mod]
roots = ["mod"]
may_use = { web = ["web-pure", "web-adapters"] }
```

`roots` stays required, so an app that declares `may_use` is authored; to annotate a detected
app, author it at its own root under its own name (the "rename" row of
[Amendment (#794)](#amendment-794-authored-apps)). Each error is a located `invalid_rules`:
an empty table or list, a blank or repeated layer, or the app's own name is `schema`; more than
1,024 apps or layers is `too_large`. When the effective apps are known, an app name that is no
app is `reference` and one that several apps share is `ambiguity`; a listed layer that does not
exist, or is not a layer of that app (an ordered layer whose `app` it is, or a shared layer
that serves it), is `reference`.

This changes one row of the [#783 direction table](#amendment-783-apps-and-per-app-layers). For
a `$layers` pair whose source and destination layers share no app:

| Declaration | Result |
| --- | --- |
| An app of the source layer declares `may_use` of an app of the destination layer, and lists the destination layer | conforms |
| An app of the source layer declares `may_use` of an app of the destination layer, and no such declaration lists the destination layer | deviates |
| No app of the source layer declares `may_use` of any app of the destination layer | unknown, with reason `cross_app`, as before |

Only the declaring app's direction is judged: `may_use` in one app says nothing about
references from the other app back into it. A judged pair is counted and excepted like any
`$layers` pair, and a deviating one fails `trellis rules check`. It still belongs to no app,
because its two layers share none: the bucket rule of the
[implementation notes (#784)](#implementation-notes-784) is unchanged, so it is counted under
`noApp`. The Architecture view still draws no layer edge for a pair between apps, judged or
not; its verdict is in the check, explain and the counts.
*Amended by [#1569: a nested app's own rules file](amendments/rules/1569-nested-rules-files.md): `may_use` names an app of its own file or any app by its reported name, and each listed layer is one of that app's layers. (Proposed.)*

## External package policy

A layer needs a nonempty `paths` or `external` collection; either selects that
layer. External selectors are closed objects with all three fields required:

```toml
[external_policy]
deny = [{ language = "rust", package = "legacy-db", stdlib = false }]

[layers.adapters]
order = 2
external = [{ language = "rust", package = "serde_json", stdlib = false }]

[layers.foundation]
shared = true
external = [{ language = "rust", package = "std", stdlib = true }]
```

`language` is `rust`, `java`, `python`, `javascript` or `typescript`. `package` is a literal
canonical identity, not a glob, import alias or version; `stdlib` is required and
distinguishes standard-library targets from declared dependencies of the same
spelling. Canonical dependency names are Cargo's upstream declared package name
(preserving hyphens/underscores), Maven `groupId:artifactId`, PEP 503-normalized
Python distribution name, and exact npm name or `@scope/name`. A JavaScript or
TypeScript standard-library package is a Node catalog root, which may keep one
leading underscore (`_http_agent`). Import bindings
and version constraints are evidence, not identity. Unknown fields and invalid
identifiers are located `invalid_rules` errors. Repeats within a layer deduplicate;
two different layers selecting one external identity are a located ambiguity.
These arrays share existing configuration collection/work bounds.
*Amended by [#1266: access rules](amendments/rules/1266-access-rules.md): `[[access_rules]]` select packages, npm scopes or layers and say which sources may use them; `npm_scope` and `layer` are not accepted in `deny` or `external`.*
*Amended by [#1270: module and item paths in access rules](amendments/rules/1270-path-selectors.md): a Rust package selector of `[[access_rules]]` may name a `path` inside the package; `path` is not accepted in `deny` or `external`.*
*Amended by [#1569: a nested app's own rules file](amendments/rules/1569-nested-rules-files.md): a deny list, a layer's `external` and a package selector judge the sources of their own rules file's scope; a rule that protects a layer judges every source. (Proposed.)*

`[external_policy]` accepts only optional `deny`. An absent or empty list means no
external bans. Every positively observed matching external edge emits a reserved
`$external` instance with `status:"deviates"`, even if its source has no layer.
Nonmatches emit no `$external` row; absent edges do not prove absence. Aggregate
by source module, external identity and production/test site role with the
existing exact counts and bounded samples. Test-only instances never fail the
production CLI check. Unproved roots stay unknown, never guessed to match a ban.
*Amended by [#1269: the Rust dependency-declaration policy](amendments/rules/1269-dependency-declarations.md): `declarations = true` on a Rust `deny` entry also makes each workspace member that declares the package a deviating `$declarations` instance, one per member and role.*

`$layers` still checks direction for assigned external destinations. A ban and a
layer violation can both be reported: two policy instances, not two references.
`$external` has no exceptions. Remove or narrow a ban through a reviewed policy
edit. Neither declaration exceptions nor module-to-module exceptions accept
external package destinations.

## Roles and constraints

```toml
[roles.resource]
select = { paths = ["src/web/**"], name = "*Resource", language = ["java"] }

[roles.service]
select = { name = "*Service" }

[roles.repository]
select = { extends = "JpaRepository" }

[[rules]]
id = "layered-write-path"
for_each = "resource"
require = [{ calls = "service" }]
forbid = [{ calls = "repository" }]
```

The closed top-level keys are `version`, `layer_policy`, `external_policy`, `layers`,
`roles`, `rules` and `exceptions`. `version` is required and exactly `1`; optional collections
start empty. (#783: an ordered layer gains `app` and a shared layer gains `apps`; see
[Amendment (#783)](#amendment-783-apps-and-per-app-layers). #794: `apps` is an eighth
top-level key, a map of authored `[apps.<name>]` tables; see
[Amendment (#794)](#amendment-794-authored-apps). #855: `interfaces` is a ninth. #988:
`test_features` is a tenth; see [Amendment (#988)](#amendment-988-test-features). #1131:
`specifiers` is an eleventh, and an `[apps.<name>]` table may add `may_use`; see
[Amendment (#1131)](#amendment-1131-import-specifier-mappings-and-declared-cross-app-use).) A selector has at least one of `paths`, `name`, `language`, `extends`
and `implements`. Keys combine with AND; entries within `paths` or `language`
combine with OR. Languages are `java`, `rust`, `python`, `javascript`, `typescript`. Name patterns
match the measured nullable name; null never receives an invented name.
*Amended by [#1266: access rules](amendments/rules/1266-access-rules.md): `access_rules` is a twelfth top-level key, whose IDs share one set with `[[rules]]`.*
*Amended by [#1273: `[[centralize]]` and endpoint destinations](amendments/rules/1273-centralize.md): `centralize` is a thirteenth top-level key, whose IDs share the one set, and an access rule may select an endpoint.*
*Amended by [#1569: a nested app's own rules file](amendments/rules/1569-nested-rules-files.md): a nested rules file takes the same keys; each applies to its file's scope, and names are local to the file. (Proposed.)*

`extends` and `implements` **selectors** match direct header syntax spelling where
the grammar distinguishes it, not resolved ancestry. An unavailable or unsupported
distinction retains uncertain selection as unknown rather than silently excluding
the declaration. A header spelling match does not create a type relationship.

Each rule names an existing source role in `for_each`. Constraints are closed
single-key objects, exactly `calls`, `extends` or `implements`, naming an existing
target role. Arrays are conjunctive. Unknown keys/references, duplicate rule IDs,
invalid identities and malformed input are located errors, never ignored fields.
No annotations, recursive Boolean DSL or transitive-path syntax is supported here.
*Amended by [#1263: the `$` prefix is reserved for rule IDs](amendments/rules/1263-reserve-dollar-prefix.md): a rule ID that starts with `$` is reserved for Trellis's own rules.*

**Constraints use only fresh, selected semantic bindings (#523).** Header bases,
same-name candidates, import spelling and legacy class candidates never become
positive bindings. A document whose language has no selected producer (#483), or
no usable coverage tuple, has no bindings: its `calls` constraints return `unknown`
with `call_binding_unavailable` and its `extends`/`implements` constraints return
`unknown` with `type_relationship_unavailable`. They retain actual measured
call/header evidence.

With a selected producer, a measured call of the declaration counts when its fresh
binding is resolved, direct (or a constructor) and its internal target is a
declaration of this snapshot that the target role selects; the binding is added as
`semanticBinding` evidence. A type relationship counts when it is a fresh
`extends`/`implements` relationship of the declaration whose internal target the
role selects (`typeRelationship` evidence).
*Amended by [#2005: calls between JavaScript and TypeScript, and `new` of a class](amendments/mcp-readonly-pilot-contract/2005-callers-js-ts.md): in JavaScript and TypeScript, a call bound to a class's own constructor also counts for a role that selects the class.*
Then:

- `require` **conforms** with one counted binding, and otherwise stays `unknown`:
  absence of a required edge never establishes a violation (`required_call_absent`,
  `type_relationship_absent`, or `…_incomplete` while bindings are missing).
- `forbid` **deviates** with one counted binding. A forbidden call **conforms** only
  when every measured call of the declaration has a fresh binding that is external
  or direct to a declaration outside the role, in a document the producer covers
  completely; otherwise it stays `unknown` with `call_binding_incomplete`. Forbidden
  type relationships never conform by absence.

*Amended by [#1982: an external name that may be the checkout's own](amendments/mcp-readonly-pilot-contract/1982-external-may-be-ours.md).*

*Amended by [#1872: a rule's calls include those in closures](amendments/rules/1872-calls-in-closures.md): a call in a closure counts for its nearest named function, or without one for the container around it.*

Unbound, stale, ambiguous, unresolved and dispatched (virtual, interface, dynamic or
unknown dispatch) calls, and targets a role selects only by `extends`/`implements`
selector, are uncertain. A rule instance whose declaration is certainly selected
deviates when any constraint deviates and conforms when every constraint conforms;
otherwise, including whenever its selection is uncertain, it is unknown. A forbidden
type relationship without a counted one stays unknown with
`type_relationship_absence_unproven`.

An instance is `conforms`, `deviates` or `unknown`. A proven deviation wins over
uncertainty, but uncertainty remains in the details. Instances deduplicate by
`(rule, sourceSetId, language, path, sid)`, even if roles/selectors overlap. Layer
checking uses the reserved rule `$layers` and one instance per observed native
source to native-module or external-package destination pair. Absent or empty `layers` disables `$layers` checks;
unassigned native module and observed external identities remain informational. Ordinary declaration rules
still run and the references view remains available.

## Path patterns

Patterns are case-sensitive, checkout-relative, slash-separated and anchored.
`*` and `?` do not cross `/`; `**` spans directories. `src/store/**` selects
descendants, **not** `src/store.rs`; name the latter separately. Absolute paths,
backslashes, NUL, dot/parent components and unsupported glob syntax are rejected.
These are not ignore-file patterns: no negation or ambient ignore semantics.
Path filters on a request select **source** instances/sites only. Destination
mapping and target-role selection still use the whole selected indexed snapshot.

## What a reference means

The shared view-time projection parses **captured source**, using stored native
declarations and their document identities. A module is an indexed file identified
by its full `DocumentKey` and native file-module SID. A projected site is identified
by document version, exact byte range and relation kind; it is not a fabricated
`occ:v2` call or semantic relationship. Native links retain their real declaration
or occurrence IDs and proof; derived structural mapping is labelled as such.
*Amended by [#1271: native path reach sites for Cargo path dependencies, `#[path]` and `include!`](amendments/rules/1271-path-reach-sites.md): a Cargo path dependency's site is structural, at range `{0,0}` with no lines; it is not a source position.*
*Amended by [#1959: imports of a Rust module lead to the module's file](amendments/rules/1959-module-imports.md).*

Supported mapping is deliberately narrow:

- **Rust:** proved conventional module roots and lexical `crate`/`self`/`super`
  paths, explicit aliases/reexports and wildcard name exposure follow at most four
  import/reexport edges. Native final-owner mapping and real intermediate-module
  proof stay distinct. A wildcard can provide positive native mappings while
  residual unknowns remain; no native or external member inventory is invented.
  A private glob (`use super::*;`) maps only the exposed names its scope spells
  (#986): an identifier anywhere in that module or block outside the glob itself,
  macro arguments and nested items included. Comments and strings are not uses.
  This is syntax, not binding: a shadowed or unrelated identifier of the same
  spelling still counts, and a trait used only through its methods, or a name only
  a macro expansion spells, does not. A glob none of whose names is spelled is
  unknown with reason `rust_wildcard_unused`. A re-exporting glob (`pub use`,
  with any visibility) still exposes every name. Syntax the walk cannot read
  (a parser error, or past the syntax bounds) proves no name unused.
  Captured Cargo declarations and reviewed `std/core/alloc` roots prove package
  targets, never semantic calls. An inline `crate::`/`self::`/`super::` path with no
  `use` item resolves like an import of the same path, and a `pub(crate)` module or
  item is visible throughout its own crate (#828). A `pub(self)`, `pub(super)` or
  `pub(in path)` item is certain where it is visible (#1209, owner ruling 2026-11-18):
  in its own module and every module below it, and at a site whose module is the
  module the visibility names or below it. That module is read from the item's own
  module: `crate`, `self` or `super`s, then the names of single `mod` items, and it
  must be the item's module or one of that module's ancestors. Anything not proved
  stays unknown: a site outside that module, a path that names no such ancestor, a
  path that does not start with `crate`, `self` or `super`, a visibility the walk does
  not read (a comment inside it), a lookup from another workspace member, a glob's
  export set (which no one site reads) and a restricted `use`. The path inside
  `pub(in ...)` is itself a site and is not changed. A named re-export can share its module's
  name (`mod parse; pub use parse::parse;`, #1162). Looking such a name up asks for
  the path prefix `parse` in the same scope again, and that repeated lookup is
  answered from the scope's own `mod parse` item only when all of this holds: the
  crate's manifest proves edition 2018 or later (a literal `[package] edition` of
  `2018`, `2021` or `2024`, or one inherited from the root manifest's
  `[workspace.package]`; no target table of the package, `[lib]`, `[[bin]]`,
  `[[example]]`, `[[test]]`, `[[bench]]` or any other, has an `edition` key of any
  value, since a target can compile any file under its own edition; the manifest has
  no top-level array with an entry that is not a table (so no `cargo-features` list
  that is not empty) and no `package.workspace`; and no other retained package
  manifest names the crate's root file as one of its target roots, a target `path`,
  a string `package.build` or a conventional root (`src/lib.rs`, `src/main.rs`,
  `build.rs`), or has it under a directory Cargo discovers targets in; and no
  retained package manifest of the checkout names a target or build path that is
  absolute, which relates to no checkout file and so leaves no crate of the checkout
  proved), the
  scope has exactly one `mod` item of that name, the item is unconditional, and its
  file was read whole. Otherwise the repeated lookup stays unknown, as it was: a
  crate with no captured manifest, no `edition` key or edition 2015 (where a `use`
  path starts at the crate root and can name another module), and a prefix that the
  scope binds only through an import, a glob or a macro. The same proof decides where
  any other `use` path starts (#1166, owner ruling 2026-11-16): a `use` path whose
  first segment is not `crate`, `self` or `super` starts in its own scope from
  edition 2018, and at the crate root in edition 2015. Inline paths start in their own
  scope in both editions and are not affected. In a crate whose manifest does not prove
  edition 2018 or later, a crate with no captured manifest included, such a `use` path
  outside the crate root's own scope is unknown when the two readings can differ: the
  2018 reading finds the first segment below the crate root (in the `use`'s module or a
  block of it), or as a dependency, and the crate root binds that name too, or may bind
  it through a glob import, a macro or an attribute that makes its scope opaque (see
  below; an inner `#![...]` it does not read included). Only an `extern crate`
  that keeps its crate's own name (`extern crate dep;`, not `extern crate dep as
  other;`) at the root names the same crate as the 2018 reading's dependency, so a
  dependency path through it keeps its package target; the root's `std` and `core` are
  taken to be those crates, as the `extern crate` that the compiler adds to a 2015 crate
  root binds them, and a macro at the root that defines another item of either name is
  not detected. When the crate root binds nothing of that name, a 2015 crate could not
  compile the root's reading, and the path resolves as before. The edition proof covers
  what manifests claim; a file that another crate pulls in from source
  (`#[path = ...] mod`, `include!`) is not detected, which is a stated limit. The
  four-edge limit is unchanged.
  Cargo workspace member crates (#772,
  owner-ratified 2026-11-10) are also proved roots: the members are the retained
  nested `Cargo.toml` directories that the captured root `[workspace] members`
  literal paths and simple globs match and `exclude` does not, plus the root package.
  A member's library root is its `[lib] path`, else `src/lib.rs`, and its binary root
  `src/main.rs`, which Cargo discovers unless `autobins = false`; its crate name is `[lib] name`, else the package name
  with `-` as `_`. In a member, an otherwise unbound first path segment names another
  member's library root when a `[dependencies]` or `[dev-dependencies]` entry (also
  under `[target.*]`) has a `path`, or inherits a root `[workspace.dependencies]`
  `path` with `workspace = true`, that is that member's directory: a renamed entry
  (`package = "..."`) binds its key, any other the target's crate name, and a binary
  binds its own package's library. Local names shadow such a crate, and only `pub`
  items are visible through it, not `pub(crate)` ones. Two members with one package name, one root file
  claimed twice, one name bound to two crates, a member manifest that is not valid
  TOML and a path dependency outside the members prove nothing and remain unknown.
  *Amended by [#1265: Rust external packages of Cargo workspace members](amendments/rules/1265-cargo-member-packages.md): each proved member crate root binds its own manifest's packages; build dependencies bind nothing in lib/bin sources.*
  *Amended by [#1271: native path reach sites for Cargo path dependencies, `#[path]` and `include!`](amendments/rules/1271-path-reach-sites.md): each `path` dependency entry is also an `import` site from the member's crate root to the dependency's library root; it binds no name and never feeds crate ownership or the edition proof.*
  *Amended by [#1569: a nested Cargo workspace root is proved from its own manifest](amendments/rules/1569-nested-workspace-roots.md): a retained nested `Cargo.toml` with a `[workspace]` table is a workspace root with this same member model when it is disjoint from every other root; one that overlaps is not proved and changes nothing.*
  *Amended by [#1569: a declared path dependency binds across Cargo workspaces](amendments/rules/1569-cross-workspace-dependencies.md): a `path` dependency also binds a proved package of another workspace; with no declared dependency nothing resolves across.*
  Nothing runs `cargo metadata`, and manifest parsing shares the reference work bound.
  Custom roots/`#[path]`, macro/cfg uncertainty, ambiguous ownership and depth beyond
  four remain unknown. A macro call makes its module or block uncertain: its expansion
  could bind any name, so a first path segment that scope does not bind itself is
  unknown there. Syntax decides what a macro call is (#1163): an expression statement
  counts when a macro call lies anywhere in it, nested blocks included, and a `!=`, a
  unary `!` or a `!` in a string or character literal does not. The standard library's
  statement macros are the exception (#1210, owner ruling 2026-11-18): `format!`,
  `format_args!`, `print!`, `println!`, `eprint!`, `eprintln!`, `write!`, `writeln!`,
  `vec!`, `matches!`, `assert!`, `assert_eq!`, `assert_ne!`, `debug_assert!`,
  `debug_assert_eq!`, `debug_assert_ne!`, `panic!`, `unreachable!`, `todo!`,
  `unimplemented!`, `concat!`, `stringify!`, `include_str!`, `include_bytes!`, `env!`,
  `option_env!`, `line!`, `column!`, `file!`, `module_path!`, `cfg!` and `dbg!` expand to
  an expression and bind no name, and `thread_local!` declares exactly the statics it
  spells, each read as a value the catalog does not follow, so a path through one stays
  unknown. A call to one of them leaves its scope transparent once it is proved to reach
  the standard library's macro, and an expression statement whose macro calls are all such
  calls is read as any other statement, its nested blocks scopes of their own (a call in
  another call's arguments is an argument and is not read). A bare name is proved when no
  Rust file of the checkout spells a `macro_rules!` definition of that name (read from the
  text, so one in a comment, a string or another macro's arguments counts; at most 128
  bytes of whitespace and comments are read between `macro_rules`, `!` and the name, and
  a definition that needs more, or a file whose text was not read, could define any; each
  byte read is charged to the reference work bound), no `#[macro_use]` or `#![macro_use]` and no
  inner attribute naming the `decl_macro` feature is read (or spelled in a file with a
  parser error), and no scope from the call's up to its module has a named import that
  binds the name or skipped anything. On a checkout that compiles nothing else can take
  the name's place: rustc reports a macro of the name that a glob, or an import another
  macro's expansion writes, brings in as ambiguous (E0659), and a `macro_rules!` that
  another macro's expansion defines does not shadow the standard library's (rustc probes on
  editions 2021 and 2024, recorded with #1210). `std::name!`,
  `core::name!` and `alloc::name!`, with or without a leading `::`, are proved as a known
  attribute macro's package is (below), with the first segment the standard library
  instead of a dependency. A `thread_local!` counts only as a statement of a block or
  module. When a proof fails, the call makes its own scope and the scope of the outermost
  statement holding it opaque, as any macro call does. `include!`, every other macro and a
  call under any other path stay opaque, and so does a statement holding one.
  *Amended by [#1271: native path reach sites for Cargo path dependencies, `#[path]` and `include!`](amendments/rules/1271-path-reach-sites.md): a `#[path]` module and a proved standard-library `include!` are also `import` sites of the module at their path, or `unknown` with a named reason; the scope stays opaque and the module stays a custom root.*
  Four dependencies' statement macros are read the same way (#1223, owner ruling
  2026-11-19): serde_json `json!`, rusqlite `params!` and `named_params!`, anyhow
  `anyhow!`, `bail!` and `ensure!`, and tracing `trace!`, `debug!`, `info!`, `warn!` and
  `error!`, each of which expands to an expression or an early return and binds no name.
  The path form `package::name!`, with or without a leading `::`, is proved as a known
  attribute macro's package is (below): the first segment must read that manifest
  dependency. A bare name needs the three checkout-wide checks above (no literal
  `macro_rules!` of the name, no `#[macro_use]`, no `decl_macro`) and, in the nearest scope
  from the call's up to its module that imports the name by name, exactly one certain
  `use package::name;` whose path is proved the same way; with no such import in those
  scopes, one certain glob among them over an ancestor module (`super::*`,
  `super::super::*` or `crate::*`) whose own named import of the name is that one. On a
  checkout that compiles nothing else can take the name's place: a macro of the name that
  another glob, an outer scope's import or an import another macro's expansion writes
  brings in is ambiguous (E0659), and a `macro_rules!` that another macro's expansion
  defines does not shadow the import (rustc probes on editions 2021 and 2024, recorded
  with #1223). These proofs read which scopes are opaque, so they are rechecked after any
  proof fails. A raw identifier is the same name as the plain one (`r#bail` is `bail`) in
  a declaration, an import and a path alike. A non-empty `use` segment of any other form
  is not read: that import is skipped and its scope cut (opaque); a leading `::` before a
  single path (`use ::anyhow::bail;`) is such a segment. An empty group prefix
  (`use ::{anyhow::bail};`, `use {anyhow::bail};`) adds no segment, so the paths in the
  group are read as written and proved as any other import is. A chain of two globs or more, an alias (`use tracing::info as note;`), a
  re-export through the checkout's own modules, a renamed dependency and an
  integration-test crate under `tests/` without a proved crate root stay unknown. A macro
  call inside a
  `static` or `const` initializer is an expression, which cannot bind an item (#1191):
  it makes only that initializer uncertain, not the module or block that holds the
  item. An attribute on an
  item, or an inner `#![...]` on a module or block, makes that scope opaque in the same
  way unless the catalog reads it (owner ruling 2026-11-17): `cfg` and `cfg_attr` make
  the item or scope conditional, `#[test]` the item, and `#[path = ...]` a custom root;
  the built-in attributes that bind no name, `allow`, `warn`, `deny`, `forbid`,
  `expect`, `doc`, `inline`, `repr`, `must_use`, `cold`, `no_mangle`, `ignore`,
  `should_panic`, `track_caller`, `non_exhaustive`, `deprecated`, `link`,
  `recursion_limit`, `no_main`, `global_allocator` and the tool attributes `rustfmt::`
  and `clippy::`, change nothing, in the outer and the inner form (a macro cannot be
  used as an attribute under one of those names); `#[derive(...)]` changes nothing in
  its outer form only, as it applies only to an item, and an inner `#![derive(...)]`
  makes its scope opaque. A derive helper changes nothing on
  an item when a `#[derive(...)]` written earlier on the same item names a derive that
  registers it, by the derive's last path segment: `serde` after `Serialize` or
  `Deserialize`; `clap`, `command`, `arg` and `group` after `Parser`, `Args` or
  `Subcommand`; `clap` and `value` after `ValueEnum`; `error` after `Error`. Written
  before that derive, after another derive or with none, the helper's name is an
  attribute macro and the scope is opaque. Two attribute macros change nothing once
  their package is proved (owner ruling 2026-11-17), because their expansion re-emits
  the item alone and binds no name its paths can see: `#[tokio::main]` and
  `#[tokio::test]`, with any arguments and with or without a leading `::`, on a
  function whose body has no inner attribute (tokio-macros lifts those onto the
  function); and `#[async_trait]`, `#[async_trait(?Send)]` and
  `#[async_trait::async_trait]` on a trait or a trait impl that spells no `__self`
  (the binding that takes the place of `self` in its method bodies). The package is
  proved when the path's first segment, read from the item's scope, is bound by no
  nearer item, import or opaque scope and by no glob that could export it (unlike a
  dependency path, a glob over another dependency is not waived: it could export a
  module of that name), is a root manifest dependency of package `tokio` or
  `async-trait` without a rename, and the crate root binds that name by nothing but an
  `extern crate` of the same name (`extern crate other as tokio;` would take its place;
  with `extern crate tokio;` only an item outside the crate root's own module is
  proved).
  *Amended by [#1265: Rust external packages of Cargo workspace members](amendments/rules/1265-cargo-member-packages.md): the dependency must be in the manifest of the site's own crate, not the root manifest.*
  A bare `#[async_trait]` is proved only
  through exactly one `use async_trait::async_trait;` in the nearest scope binding
  `async_trait`, with no item, glob or opaque scope before it: a re-export such as
  `use axum::async_trait;` is not read. A leading `::` in a crate not proved to be of
  edition 2018 or later also needs the crate root not to bind the name otherwise.
  `#[tokio::test]` makes its function exist in test builds only, as `#[test]` does.
  When any of this is not proved, the attribute makes its scope opaque as any other
  does. The proof trusts the package name: a `[patch]`, a git dependency or a source
  replacement that names another crate `tokio` or `async-trait` is not detected (a
  recorded limit). Any other attribute, `tokio::main` or `async_trait` without that
  proof, `no_std`, `no_implicit_prelude` and `macro_use` included, makes its scope
  opaque. A glob re-export of a module that
  declares an item of the module's own name (`mod same; pub use same::*;` where `same`
  declares `fn same`) does not get the answer a named re-export gets (#1162): that item,
  reached through the glob (`crate::parent::same`), stays unknown. This is a recorded
  limit (owner ruling 2026-11-17): no occurrence was found in this repository or in a
  second real checkout.
  An enum variant path, `Enum::Variant`, maps to the file that declares the enum
  (#1200), wherever that is: in the site's own file, through an import or a renaming
  import, or along a `crate::`/`self::`/`super::` path, and as an import
  (`use crate::kinds::Kind::Unit;`). The path before the variant must prove exactly one
  certain enum declaration, as any other path segment must prove its module, and the
  enum's body must spell the variant once, with no `cfg` or `cfg_attr` on it. The
  attributes on the variant are read from the parsed attribute's path, comments and `r#`
  ignored, and every one must be a known inert one (`doc`, `allow`, `warn`, `deny`,
  `forbid`, `expect`, `deprecated`, `default`, and the helpers `serde`, `error`,
  `command` and `value`); any other attribute, such as a `cfg` spelled through a path,
  leaves the variant unknown. A braced variant (`V { x: u8 }`) has no value constructor
  and binds the type namespace only, as a braced struct does: its type-position uses
  (`Kind::V { x: 1 }`, patterns) and its import map to the enum, while a value path
  `Kind::V`, which can name a same-named associated item, stays unknown. Tuple and unit
  variants bind both namespaces. This is
  sound because a variant is found before any associated item of the same name, so no
  `impl` or trait can take its place; an enum body holds no macro call, and an attribute
  macro cannot apply to a variant, so the body lists every variant there is. An enum
  under an attribute the catalog does not read is itself uncertain (see above), and so
  are its variants. A variant under `cfg` or `cfg_attr`, a variant spelled twice, and a
  body with a parser error stay unknown, as do paths that go on past the variant. These
  `Type::name` paths are not resolved and stay unknown (`rust_export_name_set_unknown`):
  an inherent associated item (`Type::new`, `Type::CONST`), whose `impl` can be in any
  module of the crate and which a trait item replaces when it is not visible from the
  site; a trait's own item (`Trait::item`); a path through a type alias
  (`type Alias = Enum; Alias::Variant`) or through `Self`; and a glob over an enum
  (`use Enum::*;`), which keeps its scope's other names unknown as any glob it cannot
  expand does.
  *Amended by [#1270: module and item paths in access rules](amendments/rules/1270-path-selectors.md): a leading `::` path and a use through an imported path or a crate-root alias resolve to their package with the path they name; a path that may reach a package only through a glob, a re-export or a macro's scope stays unknown with a named reason.*
- **JavaScript and TypeScript:** the two languages share one resolver. Static
  relative imports/reexports/side-effect imports (also `import type`,
  `export type` and `import x = require("m")`) try the extensionless candidates
  `.ts`, `.tsx`, `.d.ts`, `.js`, `.jsx`, `.mjs`, `.cjs` and `index.*` of a directory,
  including for dotted names such as `./x.config`. `./x.js` also names `x.ts`,
  `x.tsx` and `x.d.ts`; `./x.mjs` and `./x.cjs` name `.mts`/`.d.mts` and
  `.cts`/`.d.cts`; `./x.jsx` also names `x.tsx`, `x.ts` and `x.d.ts`; an explicit TypeScript extension is
  literal. A trailing `/` selects only a directory's `index` file, never a
  sibling file. Several hits are partitioned by precedence: implementations in
  the importer's language, then implementations in the other language, then
  declaration-only `.d.ts` files; one hit resolves and several in the winning
  class are `module_path_ambiguous`. A JavaScript importer may therefore resolve
  to a TypeScript target and the reverse. The root `tsconfig.json` (else
  `jsconfig.json`; JSONC, `extends` is not followed) adds `paths` (exact key,
  else the longest `prefix*suffix` pattern, targets in order, targets leaving
  the checkout skipped), `baseUrl` and `rootDirs` for relative misses. An authored
  `[[specifiers]]` mapping of the rules file owns the specifiers under its prefix and comes
  before all of these (#1131; see
  [Amendment (#1131)](#amendment-1131-import-specifier-mappings-and-declared-cross-app-use)).
  Workspace packages (#773, owner-ratified 2026-11-10) come next for a bare
  specifier that `paths` and `baseUrl` leave unmatched. The member directories are
  the literal paths and simple globs (`*` within a segment, `**` across segments;
  a `!` pattern excludes) that the captured root `package.json` names in
  `workspaces` (an array of strings, or `{packages: [...]}`) and the captured root
  `pnpm-workspace.yaml` names in `packages`. That file is read with a bounded YAML
  subset: top-level `key:` mappings, a block or one-line flow sequence of plain or
  quoted strings, and `#` comments. Absolute or traversing patterns name nothing;
  more than 256 patterns, an unsupported shape, tabs, anchors, tags or a second
  document make the workspace unreadable. Each retained nested `package.json`
  (outside `node_modules`) in a member directory maps its `name` (including
  `@scope/name`) to that directory. A bare `name` resolves to the member's entry:
  `exports` when it is a single `./` string, else `module`, else `main`, else the
  directory's `index` file, by the extension rules above. `name/sub/path` resolves
  to that member-relative path, unless a single-string `exports` closes subpaths.
  Any other `exports` keeps the member `javascript_workspace_exports_unsupported`;
  two members with one name are `javascript_workspace_package_ambiguous`; an entry
  or subpath leaving the member is `javascript_workspace_entry_unsupported`; one
  naming no indexed script is `javascript_workspace_entry_not_indexed`. A
  workspace config, or a member `package.json`, that cannot be read makes bare
  specifiers that resolve nowhere else `javascript_workspace_unreadable`. A member
  name never falls back to an npm or Node label; an unreadable workspace still
  may. No `node_modules`, package manager or execution is involved, and
  scip-typescript's `--yarn-workspaces` and `--pnpm-workspaces` producer flags
  remain out of scope. A bare specifier falls back to a package only when no
  local module matched; an ambiguous local match stays `module_path_ambiguous`. A
  config that cannot be read leaves relative resolution unchanged and reports
  bare specifiers that match no package as `tsconfig_unreadable`. `export = x`
  sets an unknown name set; `.cts` ends export following. `export * from`
  forwards proved named exports, never `default`. Explicit exported names shadow star names; distinct surviving declarations
  collide, while routes to the same native declaration deduplicate. Import-binding
  reexports retain the original identity; a proved local variable alias keeps its
  own native binding identity and owner, not its initializer's. Proved forwarding
  follows at most four edges. Name expansion into `.cjs`, cycles, unsupported
  namespace/CommonJS/dynamic exports, unproved bindings and over-depth forwarding
  retain unknowns; ordinary static module edges remain available. External stars
  may label a package but provide no names and leave residual uncertainty;
  an explicit proved export settles only its matching name. Supported static
  literals use the resolver's documented decoding subset, not runtime execution.
  Bare imports can label npm dependencies of the nearest captured `package.json` or
  the exact reviewed Node catalog below, after `paths`/`baseUrl` and workspace
  members fall through; the identity carries the
  importing file's language (`javascript` or `typescript`). Relative misses never
  fall back to builtin or npm labels.
  *Amended by [#1264: literal dynamic imports resolve](amendments/rules/1264-literal-dynamic-imports.md).*
- **Python:** captured `m.py` or `m/__init__.py` layouts at the checkout root or
  a declared source root require unique module ownership and proved `__init__.py`
  package prefixes. Declared source roots (#771, owner-ratified 2026-11-07) are the literal relative
  directories the captured root `pyproject.toml` names in `tool.uv.workspace.members`,
  `tool.setuptools.package-dir` key `""` and `tool.setuptools.packages.find.where`,
  plus the parent directory of each `tool.hatch.build.targets.wheel.packages` entry.
  Glob, absolute or traversing entries, malformed TOML and nested manifests declare
  nothing. A top-level module name claimed under two roots is ambiguous; deeper
  segments continue only under the root that proved their prefix, and a file
  proved under two roots has no package membership. Relative
  imports follow captured package membership; absolute imports use only those
  proved root conventions. No suffix search, namespace-package or `sys.path`
  discovery is performed. A single unconditional literal `__all__` list of
  supported string literals selects exactly its proved names, including private
  spellings. Without `__all__`, proved public top-level names are exposed.
  Dynamic, mutated or conditional `__all__` cannot fall back to that public-name
  inventory. Proved simple import aliases and forwarding retain original native
  declaration identities and follow at most four module/import edges; wildcard
  edges reach final declaration-owner files and keep real intermediate proof
  separately. Distinct competing names, cycles, a fifth edge, missing selected
  names, dynamic exports, unsupported string decoding and unproved local layout
  remain unknown. Independently proved names can map while residual uncertainty
  remains visible; partial decoding or inventory never claims complete exports.
  Explicit/local bindings settle matching names, but an external star supplies no
  names and keeps wildcard-only bindings uncertain. Reviewed stdlib labels are
  package-only; third-party distributions remain unknown without authoritative
  captured import-name mapping. This is not Python execution or runtime binding.
- **Java:** captured declared packages and public top-level class/interface/enum/record
  declarations prove ordinary single-type and on-demand imports and qualified-type
  paths. On-demand imports enumerate only the exact package, not subpackages.
  Explicit/local type bindings shadow on-demand names; distinct competing native
  types remain unknown, while independent names can still map. Static imports,
  nested/member types and unproved bindings stay unknown. The reviewed `java`
  root supplies a package-family label. `javax` requires an exact containing
  package in the [pinned OpenJDK 25 public-export catalog](java-standard-library-catalog.md).
  Both labels remain package families, not selected-JDK member availability.
  Maven/Gradle coordinates alone do not prove third-party import prefixes.

Comments and string decoys are ignored; actual import module-specifier strings
are syntax. Unsupported coverage and unresolved counts stay visible. Paths hidden
behind unproved aliases are not claimed covered. Rust/Java external-name
uncertainty does not veto an independently proved in-repo wildcard name; two
native candidates, macro/cfg uncertainty or unproved explicit bindings still do.
Python/JavaScript/TypeScript retain wildcard-only names as unknown under external-name
uncertainty unless an explicit/local binding settles them. This is **syntactic,
structurally mapped reference evidence**, not a compiler dependency graph,
resolved library membership or call binding. A positive mapped upward reference can deviate under this syntax contract;
no observed edges cannot prove no semantic dependencies.
*Amended by [#1958: a path or import in a measured macro is a gap](amendments/mcp-readonly-pilot-contract/1958-macro-paths.md): such a gap can make a list of file references partial. A rule check reports the path or import neither as a deviation nor as unknown; it checks only a call or type in the checkout that a semantic binding proves there.*

Counts aggregate `(source module, destination module, source role)`, with bounded
deterministic sample sites and exact omitted-sample counts. Sampling does not
truncate counts or verdicts. Parse failures, cancellation and work bounds fail
atomically, not as a healthy-looking partial projection.

Python coverage follow-ups from [PR361 review](https://github.com/SquashMerge/trellis/pull/361#issuecomment-6431615903):
`from . import x` and `from pkg import sub` can map to the package initializer
instead of the child module, so child-module edges can be missed. Dynamic writes
through `setattr(sys.modules[__name__], ...)`, `vars()[...] = ...` and
`__dict__.update(...)` are not fully tracked; this projection does not claim
complete detection of dynamic namespace mutation. Tuple `__all__` remains
unknown under the ratified literal-list-only rule.

*Amended by [#1956: names imported from a Python package](amendments/rules/1956-python-imported-names.md).*

## Production and test evidence

A site's role comes from its innermost enclosing **stored** native declaration,
falling back to the stored file-module owner. Ambiguous ownership is unknown.
There is no read-time path classifier. One read-time cfg rule applies (#988, owner
ruling 2026-11-14, recorded in Decision 0011): a Rust site whose stored role is
production is test when it, or syntax enclosing it, carries an attribute that
marks test code under Decision 0011 point 3. This covers what is no declaration and
so has no stored role of its own, under `#[cfg(test)]` or `#[cfg(all(test, …))]`: a
statement, a block, a match arm, a `use` item, a field of a struct, tuple struct or
struct expression, an enum variant, a parameter, a generic parameter, and an element
of an argument list, array or tuple. A block or function body that starts with
`#![cfg(test)]` is covered too. `cfg(any(test, …))` and
`cfg(not(test))` do not mark. The rule changes reference-site roles only; declaration
roles stay stored, and the call tools' `callerRole` is the caller declaration's
stored role as before.
[Decision 0011](semantic-evidence/decisions/0011-test-production-declaration-role.md)
governs the role: Rust `cfg(test)` and inherited positive test markers are test;
`cfg(feature = "test-support")` is **production**, not a third role, unless the rules file
names the feature in [`test_features`](#amendment-988-test-features); then the reference
sites under its gate are test at read time. A filename
such as `src/testing.rs` alone does not override the stored role.

Test references/instances are reported separately and never count as violations. Test-only policy comparisons retain their underlying
status and a `test_only` reason, including hypothetical deviations; only the
production counts determine failure.
A mixed file can therefore contribute production and test references separately.
Older baseline wording that classified feature-only test-support seams as test
must not override Decision 0011.
*Amended by [#1273: `[[centralize]]` and endpoint destinations](amendments/rules/1273-centralize.md): a client call is an endpoint site with the #788 role, except that a Rust site gated only by `test-support` is test only when `test_features` names it.*

## Reviewed exceptions, not count baselines

An exception names an existing `rule`, an exact `target` and a nonblank `reason`.
For `$layers`, both `target` and required `destination` are **exactly**
`{language,path}` and identify a native file-module pair:
*Amended by [#1569: a nested app's own rules file](amendments/rules/1569-nested-rules-files.md): an exception's paths are relative to its rules file's root; one for a pair that leaves the rule-owning file's root is written in the root file. (Proposed.)*

```toml
[[exceptions]]
rule = "$layers"
target = { language = "rust", path = "src/store.rs" }
destination = { language = "rust", path = "src/navigation.rs" }
reason = "Concrete reviewed justification for this observed pair"
```

Both fields are required at each endpoint. Language is `rust`, `java`, `python`,
`javascript` or `typescript`. Paths are nonempty, literal, case-sensitive repository-relative
paths, not globs, basenames or suffix matches. Wildcard markers `*` and `?` are
invalid, as are absolute paths, backslashes, NUL, colons, empty components, `.` and
`..` components. Existing path-length bounds apply. There is no case normalization
or layer-specificity matching. Extra endpoint fields, including `source_set` and
`sid`, are invalid for `$layers`; the old full-identity layer form is not accepted.
No new version, syntax tag or compatibility mode is needed.

Portable matching requires exactly one source-set ID in the **full admitted
checkout snapshot**, including document and retained-manifest identities, before
request-source filters. Multiple languages in one source set are valid. A second
source set is a located `invalid_rules` / `ambiguity` error even if its paths,
languages, roles or edges are unrelated to the exception or hidden by a filter.
The error aborts evaluation without partial instances; filters cannot choose the
scope. Within that unique scope, both native module endpoints must match their
respective literal language/path pairs. An edit that changes a module's native SID
but keeps its language/path is covered. A rename or move is not covered until the
exception is reviewed and updated. An absent endpoint simply matches no pair.

A named declaration-rule exception retains its **exactly four-field** target
`{source_set,language,path,sid}` and forbids `destination`:

```toml
[[exceptions]]
rule = "resource-service"
target = { source_set = "ACTUAL_SOURCE_SET", language = "java", path = "src/Resource.java", sid = "sid:v1:00000000000000000000000000000000" }
reason = "Concrete reviewed justification for this declaration"
```

The named rule must exist. Copy the actual emitted source-set ID and native
declaration SID, not a name or presentation label. A changed declaration SID or
source set does not match. Portable targets are invalid for declaration rules. Duplicate rule/endpoint tuples, blank reasons and other
closed-schema violations are located `invalid_rules` errors, not partial results.
Module exceptions never accept package destinations, and `$external` has no
exceptions; narrow a ban through a reviewed policy edit.
*Amended by [#1266: access rules](amendments/rules/1266-access-rules.md): an access-rule ID takes the `$layers` file-pair form.*
*Amended by [#1268: `production = false` layers and `$non_production`](amendments/rules/1268-non-production-layers.md): `$non_production` takes the same file-pair form when a layer has `production = false`.*
*Amended by [#1273: `[[centralize]]` and endpoint destinations](amendments/rules/1273-centralize.md): centralize rules take no exceptions, and an access-rule instance with an endpoint destination takes none.*

An exception keeps the underlying status, constraints, exact reference counts and
evidence, sets `excepted=true` and records its original reason. It is excluded from
deviation totals. An approved module pair allows additional sites on that same
pair, **not** a new source, destination, language or path. Production and test rows
remain separate; the role-neutral pair can decorate both, but test-only rows never
fail production checks. A null-destination unknown is not a module pair. A config
entry with no observed pair creates no instance and proves no absence.

Portability changes only exception TOML and matching. JSON targets and module
destinations retain their full native identities, including `sourceSetId` and actual SIDs, with
unchanged evidence/provenance closure. Explain requests still use the actual full
native identities from evaluated instances, never `{language,path}` in their place.
There is no scalar-count ratchet, separate mining engine, historical-count import
or automatic baseline write. A proposal may suggest exceptions only for current
positively witnessed production deviations for human review; historical #163
counts are not current facts.

## One code snapshot, separately identified configuration

References, checks, explanations, CLI and prompt use one daemon-owned admitted
snapshot with the complete `{indexGeneration,indexRevision}` pin and existing
checkout/root/finish fences. A stale pin fails; no moving-head joins or stale-pin
fallback. Projection is not persisted, writes no `index.db`, and changes neither
native producer output nor Stage 3 extraction.

The one current-file exception is root `.trellis/rules.toml`, read once per
check/explain/prompt as bounded configuration. A references read takes two things from
it: the `test_features` list (#988) and the `[[specifiers]]` mappings (#1131), through the
same bounded read. That read is lenient: a missing or invalid file names no test feature and
maps no specifier, and the references read still answers, with no rules descriptor in its
response. Check, explain and prompt still
fail with a typed `invalid_rules` error on an invalid file.
Its descriptor is `{path:".trellis/rules.toml",source:"checkout-config",contentHash}`.
**The code pin does not identify these rules bytes.** Editing only rules can change
the digest and outcome at an unchanged code pin. Code evidence never falls back
to live source. Missing config permits a proposal from scratch; check/explain fail
`rules_not_found`, whose MCP message names the `trellis_propose_rules` prompt (#769). Explore fails so only for a rule; for any
other target it leaves its `rules` section out (#1940).
Malformed config fails all three atomically with a located error.
*Amended by [#1569: a nested app's own rules file](amendments/rules/1569-nested-rules-files.md): each nested app's `<root>/.trellis/rules.toml` is read the same way, and the descriptor's `contentHash` covers every file read. (Proposed.)*

`trellis_rules_explain` filters the same evaluated instances by exact rule/target
and, for `$layers` or `$external`, the actual native/external destination identity; it does not interpret a rule a second way.

*Proposed amendment: [#990: group explain references by declaration](amendments/mcp-readonly-pilot-contract/990-explain-group-by-declaration.md).*

`trellis rules check --format json` uses that same daemon evaluator. Unexcepted
production deviations fail the command; unknown-only evaluation succeeds.
Parser and operational failures retain ordinary nonzero error exits, not an
incorrectly successful evaluation. SARIF is deferred.

## CLI JSON

*Amended by [#991: compact rules evidence](amendments/mcp-readonly-pilot-contract/991-compact-rules-evidence.md) (proposed): `rules check --format compact` omits per-entry proofs; JSON remains full.*

```sh
trellis references --workspace /absolute/checkout --path 'src/web/**' --limit 5
trellis rules check --format json --workspace /absolute/checkout --path 'src/web/**'
```

Both are read-only daemon operations; JSON is the references default and `json`
is the default check format; `compact` omits per-entry proof fields. Repeat
`--path` for source globs. Omit it to check all
sources. Use `--pin GENERATION:REVISION` for a complete generation UUID and numeric
revision, never a bare revision. MCP uses the object pair instead. CLI references
defaults to 5 sample sites per edge; MCP references and the prompt use the same default. Both accept
1–50; neither sample limit changes exact site counts or rule results.
*Amended by [#1373: the rules diff between two revisions](amendments/rules/1373-rules-diff.md): `trellis rules diff --base GENERATION:REVISION` compares two retained revisions under the current rules file.*
*Amended by [#1475: the ratchet counts calls not judged](amendments/rules/1475-ratchet-unjudged-calls.md): the CLI's check JSON also gives each source's calls a `within` access rule did not judge, as `unjudgedCalls`; the MCP tools leave it out.*
*Amended by [#1273: `[[centralize]]` and endpoint destinations](amendments/rules/1273-centralize.md): with an endpoint selector, the CLI's check JSON also gives each source's unresolved endpoint calls, as `unresolvedEndpointCalls`; the MCP tools leave it out.*
*Amended by [#1376: `rules for`, what governs a path before an edit](amendments/rules/1376-rules-for.md): `trellis rules for --path PATH` answers what governs each of 1 to 20 file paths.*

## Work bounds and located failures

The fixed configuration read is limited to 2 MiB, with at most 1,024 entries per
named collection and 8,192 aggregate glob patterns. The locked TOML parser keeps
its default recursion guard of 80; unbounded parsing is not enabled. Structural
accounting is iterative. Projection admits at most 2 MiB per captured source or
retained manifest, before source filters. Capture already bounds the checkout's aggregate
source at 256 MiB, which reference admission checks again; the snapshot no longer repeats
that total (owner ruling 2026-11-26, [#1321](https://github.com/SquashMerge/trellis/issues/1321)). The 250,000-site bound applies both
to each raw source extraction and to deduplicated selected sites across the request.
Reference samples accept at most 50 sites per edge. Snapshot admission also caps the
inventory at 100,000 documents and 2 GiB of aggregate stored input. These bounds
refuse the entire result rather than silently dropping evidence.
*Amended by [#1273: `[[centralize]]` and endpoint destinations](amendments/rules/1273-centralize.md): resource evaluation is charged to the rules allowance, and over it fails `bounded_work: centralize resource budget`.*

**Stored input (owner ruling 2026-11-26, [#1321](https://github.com/SquashMerge/trellis/issues/1321)).**
The aggregate stored input is what the snapshot reads: each document's captured source and
its stored declaration, declaration-ancestor, signature-type, header, header-item,
parameter, call, control-region and call-region rows, each charged at its stored size as
the selected read's budgets measure rows, plus the stored retained dependency and config
inputs. A document's references, coverage roles, capability and macro rows, class rows and
class extraction are stored too, but the snapshot never reads them, so they are not
charged.

**The stored total's value (owner ruling 2026-11-26, #1321)** is set from measured charges and
peaks, after the language-lane parse (#1360). It was 512 MiB.

| checkout | stored input | Architecture build peak | budget |
|---|---:|---:|---:|
| Trellis's own checkout | 202 MiB | about 0.95 GB | – |
| 1,000-file synthetic cohort | 347 MiB | about 1.5 GiB | 2 GiB |
| 10,000-file synthetic cohort | 1.49 GiB | about 6.6–6.8 GiB | 7 GiB |

2 GiB admits the 10,000-file cohort with a third of headroom (owner ruling 2026-11-27, "go
with 2 GiB"). The 7 GiB large budget is a target for measured large codebases, not a hard
ceiling: decoded rows take about 2.4 times their stored input, so a revision shaped like that
cohort at the limit may peak near 8 GiB. Past the limit, the revision is refused, typed
`bounded_work`.

Every `bounded_work` refusal names the bound it hit (owner ruling 2026-11-26,
[#1321](https://github.com/SquashMerge/trellis/issues/1321), option A). The snapshot's byte
bounds also report the observed value: `architecture stored total: <N> bytes, over the 2 GiB
limit`, and `architecture retained input: <path> is <N> bytes, over the 16 MiB limit` for a
present retained manifest or config input (capture's own input bound). A document over the
2 MiB document bound is not refused: it is kept as its file module, `partialFiles` reason
`oversized` (below). The stored total is the whole revision's: once it is over its limit, the
read fetches no more rows, frees those it fetched, and charges every remaining document and
the retained inputs' stored lengths before it refuses. For every `bounded_work`, MCP and the
browser answer the refusal's text after `Architecture projection work bound exceeded: `, and
the CLI the error itself.

Syntax walks are bounded per document, to 128 levels and 1,000,000 visits, but one
pathological file doesn't refuse the result (#554), and neither does a file with a syntax
error (owner ruling 2026-10-31, #563). Walks skip what lies past the bounds and what lies
inside a parser error, and `partialFiles` names each such document in the snapshot, whatever
the source filter, because any document can feed resolution:

```text
PartialFile = {sourceSetId,language,path,
               reason:"syntax_error"|"depth_limit"|"visit_limit"|"evidence_budget"|
                      "oversized"|"not_utf8"|"non_regular",
               range:Range,subtrees:UInt}
```

A file has one row: `oversized`, `not_utf8` and `non_regular` win over `evidence_budget`, `evidence_budget`
over `syntax_error`, and `syntax_error` over the bounds.
`range` is the first skipped subtree or parser error, and `subtrees` counts subtrees skipped
over the depth bound, or the file's parser errors. References and declarations inside them
are missing, so absence there proves nothing, and a partial file's names stay unknown
wherever a proof would need the skipped syntax: a skipped import or declaration never proves
a competing binding absent. The field is empty when every document was read whole, and a
`limitations` entry appears when it isn't. A partial file alone doesn't change the exit
status.

A parser error can hide or misplace anything in its file, so a broken file proves less than
an over-deep one:

- In Rust, every scope of the file is opaque, and an explicit name there is unknown too. A
  file below it that its text names, but its tree doesn't declare, could have it as a second
  owner, so that file and everything below it have no proved crate.
- In JavaScript, TypeScript and Python, the file counts as dynamic: its exports are unknown.
- In Java, no type root or explicit import of the file is proved, and neither is any type of
  its package, nor any name another file's type root could lose to a type hidden there. A
  broken package declaration, or a broken file with none that still spells `package`, leaves
  the file's package unknown, which does the same for every package of its source set. That includes standard library fallbacks.
  A misspelled declaration inside the body of a broken file's first type can't be told from
  ordinary recovered text, so that file stays in the unnamed package.
- A selector's `extends` or `implements` on a type in the file is unknown, not false.

Sites that survive in the recovered tree keep the resolution their language gives them: an
intact `import` of a broken JavaScript, TypeScript or Python file still maps its literal path.

`evidence_budget` names a document published with no evidence but its file module, because
its facts exceed a [per-file budget](daemon-v1.md#current-limits) (#564), or its Rust parse
exceeds measurement's parse-work budget (#1282). `range` is the whole file and
`subtrees` is 0. Its source is still read for what others resolve through it, but it has no
sites, scores, or declarations for rules to select, so nothing resolves to a declaration
inside it. A source past the parse-work budget is never parsed again: reads take its syntax as
one parser error over the whole file, so what others resolve through it stays unknown, as for
a file with a syntax error (#1300). A read of a Rust source is held to the same budget, so it
never parses one for longer than indexing did.

`oversized`, `not_utf8` and `non_regular` name a source that wasn't read because it exceeds
`--max-file-bytes`, isn't UTF-8 (#576), or isn't a regular file (#1607). Like `evidence_budget`, it has only its file module,
`range` is the whole stored placeholder and `subtrees` is 0. Unlike it, nothing of its syntax is
known, so it proves less than a file with a syntax error: every rule above for a broken file
applies, a Rust file below it has no proved crate whatever its name, and a Java file's package
is unknown, which leaves every package of its source set unknown.

`oversized` also names a source over the snapshot's 2 MiB document bound (owner ruling
2026-11-26, [#1321](https://github.com/SquashMerge/trellis/issues/1321)). A source that size is
indexed only under a raised `--max-file-bytes`. The snapshot keeps only its file module,
never parses it, and reads on: the revision is not refused. `range` is the whole file and
`subtrees` is 0, and every rule above for a source that wasn't read applies.

Reference work has one request-wide allowance of
`min(100_000_000, 6_250_000 + 25_000*N + 640*K)` units: 1.25 times the earlier
`5_000_000 + 20_000*N + 512*K` (owner ruling 2026-11-27, #1359, option A). Rules use a separate
allowance of `min(50_000_000, 5_000_000 + 10_000*N + 256*K)` units, shared by
layer assignment, exact glob comparisons, declaration evaluation and evidence.
`N` counts all admitted source documents, including empty documents and
unselected languages. `K` is the ceiling KiB of the aggregate captured UTF-8
source bytes plus present retained-manifest bytes, rounded once after summing.
Absent manifests add no bytes; configuration bytes do not enlarge either
allowance. Both allowances use the whole admitted snapshot before source
filters, sample limits or rule selection, and arithmetic saturates at the
absolute ceilings. Explain only prunes an already admitted evaluation; its
package-closure recomputation is bounded by the 50,000,000-unit rules ceiling.

The growth terms are capacity policy, not measured runtime guarantees. AST visit
and site bounds stay fixed: visits already reset for each local traversal, and
measurements showed no visit or site pressure. Adding unrelated files should
not enlarge a pathological document's local traversal allowance or evidence
memory bound. The five-second MCP request deadline and cancellation checks are
unchanged and independent of work accounting.

Snapshot admission reads every selected document's rows on one connection, then
decodes them on at most eight workers. Per-file parsing is unbudgeted and runs as
one pass over all documents; after a failure no later document starts. Source
extraction/owner-call binding and rule declaration work run in bounded batches
of at most eight workers. Independent language catalog builds may run
concurrently, and the JavaScript catalog computes selected documents' write and
CommonJS hazards in parallel; Rust name resolution remains ordered. Workers
count local work against the phase's remaining allowance; one ordered owner
admits their counts and rows into the request total. A batch may perform
bounded speculative work, but workers never receive independent admitted
request budgets. Actual CPU work can reach about eleven times the allowance
(three catalog jobs beside eight JavaScript hazard workers) before failure is
reported, with the unchanged five-second deadline as backstop.
Serial and parallel plans use the same phases, charge units and output order.
Failure discards the whole result.

A rule diagnostic is exactly
`{code,kind,path,range,line,column,attribution,message}`. `code` is `invalid_rules`;
`kind` is `schema`, `selector`, `constraint`, `glob`, `reference`, `ambiguity`,
`too_large`, `too_deep` or `read`. The fixed `path` is `.trellis/rules.toml`. Byte ranges
are zero-based half-open; line and column are 1-based. `attribution` is `token`,
`file` or `boundary`: a file-level/depth or size-boundary location is explicitly
labelled, never presented as an exact offending token. Ordinary I/O/configuration
read errors also carry a located file attribution. No partial instances accompany
a configuration error.

## Public JSON payloads

All objects below are closed; all listed fields are required. `UInt`, `Range`,
`DocumentKey`, language tags and the complete code pin follow the
[MCP shared types](mcp-readonly-pilot-contract.md#shared-schema-and-limits).
`Target` is exactly `{sourceSetId,language,path,sid}`; `sid` is an actual native
file-module/declaration SID, not a display label. Sources and rule targets always
use this native shape. `Destination` is the closed union of `Target` and
`{kind:"externalPackage",sourceSetId,language,package,standardLibrary}`. The full
source-set/language/package/standard-library tuple defines external equality.
No path, SID, native declaration, DocumentKey, source metric or semantic call target
is invented for a package. A config descriptor is exactly
`{path:".trellis/rules.toml",source:"checkout-config",contentHash}`.
*Amended by [#1273: `[[centralize]]` and endpoint destinations](amendments/rules/1273-centralize.md): `Destination` gains `{kind:"endpoint",method,pathTemplate}`.*

### References data

`trellis_references` data is exactly:

```text
{referencesVersion:"references:v2",indexGeneration,indexRevision,
 evidenceTier:"syntax"|"mixed",semanticComplete:false,
 semanticProducers:{language,producerId}[],
 modules:Module[],externalPackages:ExternalPackage[],
 production:Edge[],tests:Edge[],unresolved:Unresolved[],
 counts:{scannedDocuments:UInt,mappedSites:UInt,unresolvedSites:UInt,semanticSites:UInt},
 partialFiles:PartialFile[],limitations:string[]}
Module = {identity:Target,revisionId,contentHash,provenanceId}
ExternalPackage = {identity:ExternalIdentity,ecosystem:"cargo"|"rust"|"java"|"python"|"npm"|"node",evidence:PackageEvidence[]}
ExternalIdentity = {kind:"externalPackage",sourceSetId,language,package,standardLibrary:boolean}
PackageEvidence = ManifestEvidence | CatalogEvidence
ManifestEvidence = {kind:"manifest",sourceSetId,nativeRevisionId,dependencyHash,
                    path,contentHash,importRoot,section,key,versionConstraint:string|null}
CatalogEvidence = {kind:"standardLibraryCatalog",catalog:"rust-standard-library:v1",
                   entry:"std"|"core"|"alloc"}
                | {kind:"standardLibraryCatalog",catalog:"java-standard-library:v2",
                   entry:"java"|"javax"}
                | {kind:"standardLibraryCatalog",catalog:"python-standard-library:v2",
                   entry:<one of the pinned CPython v3.12.0 stdlib roots>}
                | {kind:"standardLibraryCatalog",catalog:"node-standard-library:v2",
                   entry:<one of the 59 pinned Node v22.23.5 builtin roots>}
Edge = {source:Target,target:Destination,count:UInt,kindCounts:KindCounts,sites:Site[],
        omittedSites:UInt,evidenceTier:"syntax"|"semantic"|"mixed",semanticSites:UInt}
Unresolved = {source:Target,site:Site,reason:string}
Site = {ownerSyntaxId:string|null,role:"production"|"test"|null,
        range:Range,lines:Lines,relationKind:"reference"|"import"|"call"|"type",
        spelling:string,callId:string|null,
        caller:Caller|null,callerReason:CallerReason|null,
        owner:SiteOwner|null,target:ReferenceTarget|null,targetReason:TargetReason|null,
        mapping:"structural"|"semantic",provenanceId:string|null}
SiteOwner = {syntaxId:string,name:string|null,stableLookupKey:string|null}
ReferenceTarget = {syntaxId:string,displayKey:string,document:DocumentKey,lines:Lines}
TargetReason = "structural_only"|"unresolved"|"external"|"ambiguous"
KindCounts = {call:UInt,type:UInt,import:UInt,reference:UInt}
Caller = {stableLookupKey:string,syntaxId:string,name:string,document:DocumentKey}
CallerReason = "syntax_only"|"enclosing_callable_unknown"|"stable_lookup_unavailable"|"semantic_boundary"
```

*Amended by [#1684: include proved producer references and their provenance in reference displays](amendments/mcp-readonly-pilot-contract/1684-producer-references-in-native-gaps.md#explore-and-architecture-display).*
*Amended by [#1688: file-level references report their own completeness](amendments/mcp-readonly-pilot-contract/1688-reference-completeness.md#the-summary).*

#### Semantic bindings (#523)

Where a document's language has a selected producer (the per-language default of
#483: the sole published producer covering it), the projection also reads that
producer's evidence for the document, from a selected `complete` or
`partial` coverage tuple: call bindings of measured calls, resolved or external
use-site semantic references, and `extends`/`implements` relationships. Rows whose
proof is `stale`, and internal call targets not confirmed current
(`staleTarget` not `false`), are left out, so stale evidence reverts to structural
evidence. **Amendment (#936, owner ruling 2026-11-12):** `possiblyStale` rows are
read as well, so after an edit the evidence that semantic catch-up carries forward
keeps serving Architecture until a producer re-run imports `fresh` evidence that
replaces it. Each site and rule evidence row such a binding supports carries
`freshness:"possiblyStale"`, and the language's semantic tier keeps reporting its
worst freshness and counts. A call with several binding rows is represented by the row the call
graph selects (#1102): a row that names a target before an unresolved one, then the lowest raw
fact digest, then the lowest stable proof identity (the raw `derivedFrom` ID and evidence kind,
else the literal provenance ID; #1310); when that one is unusable the call has no binding.
Bindings at the same range are ordered by the same proof identity, never by a provenance ID
derived from the reading revision. Any internal target must be a declaration of this snapshot (semantic references
carry no separate current-target flag); its module is the declaration's file.

- A structural site takes in every binding inside its range, and a call joined on a
  whole invocation that starts with it. It is bound by the binding that ends where
  it ends (its callee or final name; a call binding wins over a name), else by such
  an invocation. A resolved internal binding maps the site to its target's module;
  an external binding resolves the site without a destination unless structural
  evidence proved a package. An ambiguous or unresolved binding keeps the
  structural result.

  *Amended by [#1959: imports of a Rust module lead to the module's file](amendments/rules/1959-module-imports.md).*

  *Amended by [#1493: the `self` leaf of a Rust use list is a reference candidate](amendments/contract-v1/1493-use-list-self-leaf.md): a `path as _` import site is bound by the binding where its path ends.*

  *Amended by [#1741: Rust glob imports are bound where their path ends](amendments/rules/1741-glob-imports-bound-where-path-ends.md): a `path::*` glob site, at the top of a `use` or in a group, is bound by the binding where its path ends.*
- A measured call with a resolved internal binding that no structural site covers
  (a method call, say) becomes a `call` site, and a resolved internal `type`
  reference likewise a `type` site; one site per range, a call first. A target in
  the site's own module adds no site. Calls whose binding is external, ambiguous,
  unresolved, stale or missing add no site: they are not counted, as without an
  import.

  *Amended by [#1684: merge producer reference sites after structural matching, only for display](amendments/mcp-readonly-pilot-contract/1684-producer-references-in-native-gaps.md#explore-and-architecture-display).*
- A site an external binding resolved is neither mapped nor unresolved, so `sites`
  can exceed `mappedSites + unresolvedSites`.
- A site mapped or resolved by a binding has `mapping:"semantic"` and its binding's
  `provenanceId`; other sites are `structural` with a null `provenanceId`.
  `counts.semanticSites` counts semantic sites with no residual. An edge's
  `semanticSites` counts its semantic sites, and its `evidenceTier` is `syntax`,
  `semantic` or `mixed` accordingly. The payload's `evidenceTier` is `mixed` once
  any site is semantic, and `semanticProducers` lists each language's selected
  producer.

Semantic bindings do not make the view complete: `semanticComplete` stays false,
unbound calls are not counted, and bindings outside the checkout name no package.
At most 2,000,000 semantic rows are admitted per snapshot (`bounded_work`), and
semantic sites count against the same site bound as structural ones.

Each external descriptor has nonempty `evidence`. Rust derives
`ecosystem:"cargo"` for declared packages and `ecosystem:"rust"` for the reviewed
Rust standard-library catalog. Java uses `ecosystem:"java"` and the reviewed
`java-standard-library:v2` catalog, with exact entries `java` and `javax`.
The `java` root policy is unchanged. The `javax` label requires exact containing-package
membership in the pinned OpenJDK 25 public-export catalog; parent packages and
invented descendants are not implied. These entries label package families, not
member existence or selected-JDK availability. Python uses `ecosystem:"python"` and the
`python-standard-library:v2` catalog: the exact 300 roots of the pinned CPython
v3.12.0 `sys.stdlib_module_names` source list. The
[Python catalog record](python-standard-library-catalog.md) gives its tag, commit,
source hashes and coverage. Upstream defines the same list on every platform,
including unavailable platform-specific and build-disabled modules; test modules
are excluded and only main package names are listed. This labels roots, not the
checkout runtime, installation, submodules or members. It never discovers or
checks the host Python version. Unlisted roots remain unknown. Local module
precedence and ambiguity are resolved before catalog
lookup; an unproved or ambiguous local root never falls back to an external
label. Python external star imports supply package edges, not member inventories;
their unknown names keep wildcard-only bindings uncertain unless a proved
explicit import or local declaration settles that name. Lookalike roots are not
catalog matches. Manifest evidence identifies the selected source
set/native revision and retained dependency hash, captured manifest path/content
hash, actual import root, declaration section/key and nullable original version
constraint. Catalog evidence identifies a reviewed code-shipped entry, not a
detected installed runtime. No precise source range is invented. Package evidence
is capture/catalog evidence, not native measured syntax provenance; actual source
sites and native intermediate-module proof remain separate.

Captured root Cargo, package.json and pyproject.toml bytes come from the selected revision's retained dependencies
through the same admitted read and transaction as source. There are no live
manifest reads, Cargo invocations, installed-library reads or parallel caches.
Malformed repository manifests stay unproved, not empty dependencies. Malformed
stored components fail with the existing typed integrity failure. Manifest parsing
shares the existing source/stored-byte and work bounds, with cancellation before
growth and atomic typed failure on exhaustion.

The first Rust slice applies root Cargo evidence only to proved conventional root
entry/module chains. External package labels still come only from the root
manifest: a workspace member's own registry dependencies, inherited dependencies
without a member binding, custom roots and unproved ownership remain unknown.
Workspace member crates themselves resolve as in-repo modules (#772, see above). Root
bindings distinguish upstream package names from Cargo keys/renames (including
hyphen normalization). Conflicting normalized bindings and local path dependencies
are not guessed external packages. Sections, optional and target qualifiers do
not prove installation/activation or change site roles. In particular,
`build-dependencies` and `dev-dependencies` are retained declaration evidence,
not a claim that Cargo exposes them to a production lib/bin target. Conflicting
identities across sections stay unknown; target-applicable Cargo bindings would
require a separate contract change.
*Amended by [#1265: Rust external packages of Cargo workspace members](amendments/rules/1265-cargo-member-packages.md): each proved member crate root binds its own manifest's packages; build dependencies bind nothing in lib/bin sources.*
`std/core/alloc` are reviewed root labels,
not member/API inventories. Java's `java`/`javax` labels share this external
identity shape; the javax package gate does not change that identity. Non-JDK javax
packages require independent captured mapping evidence or remain unknown; no
third-party Maven/Gradle prefix mapping is inferred. Python
third-party distribution mappings remain unsupported.
Maven groups and Python distribution names alone do not prove import prefixes.
No Python third-party mapping table, installed-distribution lookup or additional
mapping-metadata capture is part of this slice.


JavaScript and TypeScript use `ecosystem:"npm"` only for supported declarations in the
captured `package.json` nearest the importing file: the one in its directory, else in
the closest enclosing directory up to the checkout root (owner ruling 2026-11-18,
[#1088](https://github.com/SquashMerge/trellis/issues/1088)). The capture retains a
`package.json` in every directory above a JavaScript or TypeScript source, so no new
input is read. Only the nearest manifest counts: when it does not declare the root,
cannot be read or supplies no labels, the import stays unknown and never defers to an
outer manifest. The supported sections are `dependencies`, `devDependencies`,
`optionalDependencies` and `peerDependencies`. Constraints are literal decimal `M.m.p`,
`^M.m.p` or `~M.m.p`, without leading-zero components, whitespace, suffixes or compound
ranges. The original constraint is evidence, not an installed or resolved version.
Identical keys across sections merge their evidence; unsupported competing values
block that root. Duplicate relevant sections/keys or malformed JSON make manifest
proof unknown, never last-wins. Aliases/protocols, workspace/link/file/Git/URL
values, non-string constraints and unproved declarations cannot supply npm targets.
Files under different manifests that declare one package share its identity; the
descriptor carries the evidence of each manifest that labelled an emitted edge.

The #773 workspace rules are kept. A manifest with a `workspaces` field supplies no npm
labels; a manifest's own `name` never proves a dependency/self-reference. Workspace
members resolve as in-repo modules instead (#773, owner-ratified 2026-11-10; see the
JavaScript and TypeScript resolution rules), and a member's `package.json` (in a
directory the root `workspaces` or `pnpm-workspace.yaml` patterns name, with or
without a `name`) supplies no npm labels. When the workspace config cannot be read,
no nested `package.json` supplies npm labels, since any could be a member. A nested
package outside the member patterns resolves against its own manifest. Nothing in
or under a `node_modules` directory supplies or receives npm labels: installed
node_modules are never discovered or resolved. Import maps and package exports maps
beyond a single string are not discovered or resolved either.

`pkg/sub/path` proves only declared key `pkg`; `@scope/pkg/sub` proves only
`@scope/pkg`. Empty/traversal/query/hash/backslash/scheme forms stay unknown.
No subpath/export/member existence is asserted. Dependency section names never
change native source-site production/test roles. JavaScript constructor work is
request-local, once when selected JS sources need it, charged to the existing
work budget with cancellation; each lookup's walk to the nearest manifest is charged
too. There is no new capture/table/cache/live read.

Node uses `ecosystem:"node"` and `node-standard-library:v2` (owner ruling
2026-11-18, #1088): every public builtin ID of the pinned Node v22.23.5 labels its
first segment, one of 59 roots, behind `node:` and, for the 68 IDs Node also loads
bare, without it. So `crypto` and `node:crypto` label `crypto`, `path/posix` labels
`path`, and the scheme-only `node:sea`, `node:sqlite`, `node:test` and
`node:test/reporters` label `sea`, `sqlite` and `test`, while bare `sea`, `sqlite`,
`test` and `test/reporters` stay npm-inferable. These labels take precedence over npm
declarations. All other `node:` forms remain unknown. The 56 roots of the bare IDs
block npm labels, including their subpaths, so a bare subpath that is not a builtin
ID, such as `http/fake`, stays unknown; this is an intentional false negative, not
Node execution semantics. The
[Node catalog record](node-standard-library-catalog.md) gives the fixed source
pin, exact spellings, root exclusion inventory and provenance. No host runtime,
`module.builtinModules`, compiler or package-manager command is consulted.

The Rust name inventory does not register foreign function-signature bindings or
expand procedural derives. Names introduced by those forms are not a complete
export or shadowing inventory; they are an unsupported coverage gap, not proof
that no competing name exists. This projection is not compiler name resolution.

`Lines` is the existing inclusive 1-based line shape or null. Target mapping
always uses the full admitted snapshot module map internally. By the
[owner's #347 ruling](https://github.com/SquashMerge/trellis/issues/347#issuecomment-6415629907),
`modules` emits only the module/proof closure of selected sources (including
sources with no sites), native destinations of emitted production or test edges,
and real native intermediate-module proof closure. `externalPackages` contains
only descriptors for emitted external destinations, never inserted into `modules`.
Every emitted module retains its native revision, content hash and provenance.
A source filter matching no documents returns empty `modules`, `production`,
`tests`, `externalPackages` and `unresolved` arrays with zero counts; this is a complete empty
structural scope, not semantic completeness. Unrelated modules do not consume
response bytes. No cap is raised and no verdict or proof is clipped. The MCP tools
page larger selected results ([paging](mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129)); the CLI and
the browser detail reads ([Architecture view](architecture-view.md#summary-and-detail-reads-448)) keep these exact shapes.
Modules are ordered by full document key. Edges sort by source and target identities within each role
array; samples take call sites first, then the other sites, each in range, kind and spelling order. Unresolved sites sort by source,
range, kind and reason and are not clipped. `count` is exact and
`omittedSites = count - sites.length`. `limit` bounds samples **per edge**, not
edge counts or verdict scope. A `callId` is present only if an actual stored
call range encloses that site. Module provenance is the real native measured
syntax proof, not semantic proof for the association. `semanticComplete:false`
is invariant, including empty results.

### Check and explain data

Both tools return exactly:

```text
{rulesVersion:"rules:v2",indexGeneration,indexRevision,
 rulesFile:ConfigDescriptor,externalPackages:ExternalPackage[],
 instances:Instance[],testOnly:Instance[],
 counts:Counts,testCounts:Counts,unassigned:Destination[],unassignedFileCount:UInt,
 partialFiles:PartialFile[],limitations:string[]}
Instance = {rule:string,target:Target,destination:Destination|null,
            sourceLayer:string|null,destinationLayer:string|null,
            status:"conforms"|"deviates"|"unknown",excepted:boolean,
            exceptionReason:string|null,constraints:ConstraintResult[],
            evidence:Evidence[],unresolved:string[],referenceCount:UInt,
            kindCounts?:KindCounts}
ConstraintResult = {mode:"require"|"forbid",kind:"calls"|"extends"|"implements",
                    targetRole:string,status:"conforms"|"deviates"|"unknown",
                    evidence:Evidence[],unresolved:string[]}
Evidence = {document:DocumentKey,revisionId:string,range:Range,
            kind:"declaration"|"call"|"structuralReference"|"semanticBinding"|"typeRelationship",
            syntaxId:string|null,callId:string|null,provenanceId:string,
            caller?:Caller|null,callerReason?:CallerReason|null,
            lines?:Lines|null,relationKind?:"reference"|"import"|"call"|"type",spelling?:string,
            owner?:SiteOwner|null,target?:ReferenceTarget|null,targetReason?:TargetReason|null}
Counts = {comparable:UInt,conforms:UInt,deviates:UInt,unknown:UInt,excepted:UInt}
```
*Amended by [#1266: access rules](amendments/rules/1266-access-rules.md): access-rule instances, in the same shape, beside `$layers` and `$external`.*
*Amended by [#1273: `[[centralize]]` and endpoint destinations](amendments/rules/1273-centralize.md): centralize and endpoint access-rule instances, with `owners` and evidence `request`, beside them.*

*Amended by [#1373: the rules diff between two revisions](amendments/rules/1373-rules-diff.md): the diff of two check evaluations, with new, fixed, unconfirmed and unchanged deviations.*

`ConstraintResult.status` follows the [constraint rules](#roles-and-constraints):
`unknown` unless a fresh selected binding settles it. A `semanticBinding` evidence
item is the call's binding (its range is the binding's anchor, `syntaxId` the bound
target and `provenanceId` the semantic proof); a `typeRelationship` item names the
relationship's target and proof. A `$layers` instance's evidence for a semantic
site is `semanticBinding` with the site's owner `syntaxId` and the binding's
provenance; a structural site stays `structuralReference` with the source module's
native provenance. The second limitation says whether any
bindings were admitted: "Calls and type relationships have no admitted bindings and
remain unknown." appears only when no document has a selected producer.
Layer instances have no constraints; declaration instances have
null layer/destination fields and `referenceCount:0`. An unresolved reference
produces a `$layers` unknown instance with null destination, aggregated by source.
Unassigned module identities are listed even when no reference exists, using
the full snapshot module map and observed unassigned external identities. A
source filter narrows this list to the modules it selects and the external
identities they observed, and never narrows layer assignment;
`unassignedFileCount` stays the checkout-wide number of unassigned files (owner
ruling 2026-10-31, #559). Empty
or absent layers disables `$layers` instances,
not this informational list, ordinary declaration rules or references.
*Amended by [#1267: `unassigned = "forbid"` makes unassigned production files deviations](amendments/rules/1267-unassigned-forbid.md): under `unassigned = "forbid"` each listed production module is also a deviating `$unassigned` instance with a null destination.*
*Amended by [#1269: the Rust dependency-declaration policy](amendments/rules/1269-dependency-declarations.md): a dependency-declaration instance, one per rule, member, package and role, has the member's crate root as `target`, the package as `destination`, no evidence and `referenceCount:0`; the CLI payload adds `unprovedManifests`.*

Counts are independent for production and tests. `comparable` includes exceptions;
excepted instances are excluded from the three status totals while their status
and evidence remain intact. Test-only layer results retain their underlying policy status, including
hypothetical `deviates`; `testCounts` counts that array coherently. These are
hypothetical policy comparisons, **not violations**, and never fail the CLI.
Only production `counts.deviates` determines evaluation failure. Structural evidence carries actual
native source-document proof, not relationship proof. These new DTOs use their
explicit native document/revision/hash/provenance links rather than the existing
find/declaration/call tools' `coverage`/`provenance` array closure; that older
closure contract is unchanged for those tools. No new snapshot or semantic proof
is invented. Explain filters both arrays
by the exact identity and recomputes counts for that filtered output. Check and
explain include the external descriptors needed by returned instances and
unassigned identities. Explain keeps only the unassigned identities that are a returned
instance's own source or destination ([#912](mcp-readonly-pilot-contract.md#amendment-912-rules-explain-lists-only-its-instances-unassigned-ends));
`unassignedFileCount` stays checkout-wide, and check lists the whole catalog.
These pre-release `references:v2` / `rules:v2` shapes replace v1 without a
compatibility mode.

Over MCP only, both payloads add the required `page:{offset,nextOffset,total}`, and
their arrays hold one page of the
[paged sequence](mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129). Each
check/explain `Instance` keeps at most `limit` (default 5) `evidence` entries and adds
`omittedEvidence:UInt`, the exact number not shown. Counts, statuses and
`referenceCount` are those of the whole evaluation. The CLI and the browser's detail
reads return the complete arrays above. The
[#725 amendment](mcp-readonly-pilot-contract.md#amendment-725-rule-evidence-bases-status-filter-and-instance-pages)
supersedes this paragraph for MCP: evidence rows refer to a per-page `semanticBases`
table by `basisRef`; check accepts a `status` filter, its `limit` counts instances
per page and each check instance keeps one evidence entry. Under the
[#769 amendment](mcp-readonly-pilot-contract.md#amendment-769-rules-tools-point-to-the-next-call),
a check instance that omits evidence carries `nextCall`, the ready-made
`trellis_rules_explain` arguments that show the rest. Under the
[#985 amendment](mcp-readonly-pilot-contract.md#amendment-985-explains-limit-reaches-the-pairs-sites),
`omittedEvidence` counts a pair's unshown sites from `referenceCount`, and explain's
`limit` is also the sites the evaluation samples per pair. Under the
[#714 amendment](mcp-readonly-pilot-contract.md#amendment-714-rules-check-pages-deviations-first),
MCP check pages each instance array by status, deviations first, then unknowns, then
conformances.

### Classified reference evidence (#785)

**Status: proposed (owner-delegated, run 802).**

Reference evidence is a `structuralReference` or `semanticBinding` item of a `$layers` or
`$external` instance, including the items of an unknown `$layers` row. It carries all of
`caller`, `callerReason`, `lines`, `relationKind`, `spelling`, `owner`, `target` and
`targetReason`, copied from its site. `lines` is the site's lines. Constraint evidence
carries only `caller` and `callerReason`; declaration evidence carries neither. A `$layers`
or `$external` instance carries `kindCounts`, the edge's counts or, for an unknown row,
the counts of the sites it aggregates. Declaration instances have `referenceCount:0` and no
`kindCounts`.

- **R1, relation kind** (the first match wins):
  1. A structural `import` stays `import`, including JavaScript and TypeScript `require(...)`
     and `import(...)` call sites.
  2. Semantic-only sites keep `call` or `type`.
  3. A structural `reference` becomes `call` when it is the callee of a stored measured call,
     or when the semantic binding that maps it is a call binding. The site is that call's
     callee when its range is the whole invocation, lies within the callee spelling, or runs
     from the start of the invocation to the end of the callee (a qualified callee path). A
     site that is merely inside the call, such as an argument, is not promoted.
  4. A structural `reference` mapped by a type-role semantic reference becomes `type`.
  5. Anything else is `reference`.
- **R2, owner.** `owner` is null if and only if `ownerSyntaxId` is null. `owner.name` is null
  for an anonymous declaration or a module; `owner.stableLookupKey` is null when no key is
  recoverable, and always for a file module.
  *Amended by [#1886: an unnamed function expression is an anonymous function](amendments/contract-v1/1886-unnamed-function-expressions.md#what-stays-as-it-was): `owner` skips a JavaScript or TypeScript `function` expression without a name.*
- **R3, target.** `target` is non-null only for a semantic site whose binding resolves to an
  indexed declaration in this snapshot. `targetReason` is null if and only if `target` is
  non-null; otherwise it is the first of `structural_only` (the document has no selected
  semantic evidence), `external`, `ambiguous` or `unresolved`.
- **R4, kind counts.** Every site counted in an edge's `count` adds 1 to exactly one
  `kindCounts` bucket before sampling, so the four buckets add up to `count`
  (`referenceCount` on an instance).
- **R5, sampling.** An edge's sample takes its `call` sites first, then the others, each in
  the existing order. `omittedSites` is `count` minus the sites returned.

Invariants: `owner.syntaxId` equals the site's `ownerSyntaxId`, and `syntaxId` on reference
evidence. `caller` is non-null only on `call` and `import` sites. On an `import` site it
names the function that runs the import: a JavaScript or TypeScript `require(...)` or
`import(...)` whose site is its measured call.

Limits: structural type paths stay `reference` without semantic evidence, and the browser, CLI
and MCP check rules samples are 5 sites per pair. MCP explain samples up to its `limit`
(1–50, default 5) sites per pair
([#985](mcp-readonly-pilot-contract.md#amendment-985-explains-limit-reaches-the-pairs-sites)).

## Proposal workflow

The no-argument MCP prompt `trellis_propose_rules` (named `trellis_propose_layers` before
[#794](#amendment-794-authored-apps)) uses the launch checkout.
Its static list is workspace-independent; get uses the same evidence admission,
deadline, cancellation and final-root lifecycle as tools. It supplies server task
instructions separately from untrusted repository data: the pinned structural
reference view, limitations and production/test split, plus current exact rules
bytes/digest or explicit absence. The reference view is a bounded summary: counts,
limitations and edge and site totals, plus one production directory-to-directory
overview within a fixed byte budget, with an exact omitted count. The instructions'
workflow pages `trellis_references` and runs `trellis_rules_check` /
`trellis_rules_explain` for detail
([MCP amendment #770](mcp-readonly-pilot-contract.md#amendment-770-a-bounded-prompt-reference-view)).

Ask the agent for integer layer orders, explicit peer/shared policy choices,
placement justifications, exact reviewed baseline exceptions and a `rules.toml`
**diff for human review**. Ambiguous placement belongs in normal chat. Trellis
never applies that diff, samples a model, invokes a provider, elicits input or
requests indexing. Any later file edit uses the agent's ordinary authorized tools.
(#783: the prompt lists the detected apps and asks for layers per app. See
[MCP Amendment (#783)](mcp-readonly-pilot-contract.md#amendment-783-per-app-layers-in-the-proposal-prompt).
#794: it lists the effective apps, authored first, and explains how to author `[apps]`
tables; see [Amendment (#794)](#amendment-794-authored-apps).)

*Amended by [#1371: the proposal prompt proposes a rules summary block](amendments/mcp-readonly-pilot-contract/1371-rules-summary-block.md): the agent also proposes a `trellis:rules` summary block of the rules for the agent instruction file, for human review.*

MCP request and complete response bounds still apply, including prompt messages,
errors, summary text and LF. The larger static tool-catalog allowance does not
apply to prompt evidence. Whole-result overflow fails atomically; TOML and verdicts
are never clipped to make them fit.

This document does not certify production Claude Code interoperability or
interactive command display. Those require observations against the built Trellis
binary, not schema validation alone.
Resolved library members/APIs, framework/DI/events, automatic architecture inference, mining,
SARIF and the #121 UI remain separate work.
