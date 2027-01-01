# Known limitations

What Trellis cannot prove, measure, or do yet. Read this before relying on Trellis results for refactors, dead-code removal, or release checks. New to Trellis? Start with the [Quickstart](quickstart.md).

## Evidence

### What `complete` leaves out

A `complete` answer about calls accounts for every call by name that Trellis can see in the files it searched. Uses without such a name do **not** keep an answer from being `complete`. `completeness.limits` lists them on every answer:

- **For callers:** aliases, function values, re-exports, dynamic dispatch, implicit calls, and procedural macros.
- **For callees:** function values, dynamic dispatch, implicit calls, and procedural macros.

Explore's `callers` also lists other uses of a declaration as `use` rows: passed as a value, imported, re-exported, named as a type, or called by another name. It lists those that the selected type checker's evidence resolves to the declaration and that Trellis can match to a place in the source. After an edit, uses in files that still match older evidence stay listed as `possiblyStale` (`notFresh` counts them). If functions of the same name or Rust `impl` blocks were added, removed or reordered, such a row can belong to another function. Uses in the edited file can't be listed until the type checker has run again; if Trellis still knows of one, the answer has the warning `staleEvidence`. If there are too many matching uses, `notListed: "tooMany"` replaces their counts and no `use` row is shown. Any other use can be missing, for example one that the type checker missed: scip-java doesn't report Java's `import static`, and scip-typescript doesn't say what the shorthand `{ f }` means where `f` is an imported variable. Reading a property that is resolved to its getter can be listed as a `reference`, not as a call.

Calls found by name say little about a type, a field, a constant, a module, a JavaScript or TypeScript getter or setter, or a function, method or constructor that Trellis can't search for by name. Their list is never `complete`, and its status also speaks for the uses. Trellis doesn't recognize similar forms in other languages, such as Python's `@property` or the elements of a Java `@interface`: their list can say `complete` although uses without a call exist.

**An import that the type checker couldn't resolve.** A function's list can say `complete` although uses are missing, if an import of the function couldn't be resolved (#2117). Calls by its own name are still listed, but not those by another name:

- JavaScript: `const { load: read } = require("./store.cjs")`, then `read()`;
- Rust: `use crate::store::load as read;`, then `read()`, for example in code that the type checker's build left out.

**A Python source folder that only Pyrefly's settings name.** Trellis doesn't use `search-path` under `[tool.pyrefly]` yet (#2137). If only that setting names a source folder, uses across files are missing there, although each file still counts as `complete`. A usual `src/` layout works without a setting. For another folder, also name it in the settings of your build tool, such as `where` under `[tool.setuptools.packages.find]` or `module-root` under `[tool.uv.build-backend]`.

A use of another value that holds the function isn't a use of the function. If a file has `export default wrap(View)` or `module.exports = { run: View }`, users of the exported value may not be listed for `View`, and the list says `exportNotFollowed`. It can't say so in every case, for example for `export const Button = memo(View)`, where the uses of `Button` aren't listed for `View`, for `<Icons.View />` after `module.exports = { View }`, or for a file loaded with `import('./view')`.

**Zero callers in a `complete` answer does not prove that a function is unused.** Search the repository's text for its name. That also finds calls Trellis misses in a [Rust file that several modules load](#rust-files-that-several-modules-load). Trellis's reference answers do not replace a text search: they report file-level references, not single functions, and exclude uses within the same file (such as a callback passed where it is defined).

A function can still be in use even when its name appears nowhere else:

- it is reached through a trait or interface, or invoked by the language (such as Rust `Drop`/`Display` or Python `__iter__`);
- an attribute or macro uses it or constructs its name;
- it is public or exported and called from outside the repository.

### Syntax only until imported

Every language has syntax evidence only until you [import semantic evidence](quickstart.md#5-add-semantic-evidence). This matters most for Java and Python, where many calls go through receivers whose type syntax alone cannot determine. Calls without a verified target stay labelled and are not followed.

### Stale evidence after edits

Semantic evidence is tied to one snapshot of the checkout's files in the producer's languages.

- After an edit to an indexed file, that file's semantic evidence is **stale** (falls back to syntax), and every other file's evidence from producers covering that file's language is [possibly stale](quickstart.md#stale-and-possibly-stale) until you re-import.
- Edits confined to another language leave unrelated producers fresh (for example, a `.py` edit does not affect `rust-analyzer`, #1327).
- Editing a manifest, lockfile, project config, or ignore file makes **every** producer's evidence possibly stale.
- Sequence falls back to syntax, and possibly stale calls are not expanded.
- Trellis re-runs a producer automatically only if you opted into [automatic re-runs](#automatic-re-runs). With `trellis producer pickup`, it re-imports only when the configured artifact file changes.

### Rust macros

**From source alone,** Trellis does not expand macros. It parses arguments and measures calls only inside this fixed list:

- `assert`, `assert_eq`, `assert_ne`, `debug_assert`, `debug_assert_eq`, `debug_assert_ne`, `dbg`, `eprint`, `eprintln`, `format`, `format_args`, `panic`, `print`, `println`, `todo`, `unreachable`, `vec`, `write`, `writeln`, plus `anyhow`, `bail`, and `ensure` from `anyhow`.
- `trace!`, `debug!`, `info!`, `warn!`, and `error!` from `tracing` or `log` **only** when the first argument is the format string (forms with fields such as `info!(user = id(), "…")`, or with `target:`, `parent:`, or `name:`, stay opaque).
- The first argument of `matches!`, but not its pattern or guard.

Everything else stays opaque — including `json!`, custom macros, macro definitions, and attributes. Format strings that name arguments, named-argument names, and argument lists that exceed parsing bounds also remain gaps inside measured macros and can make a file [partial](quickstart.md#partial).

**File references** (which files and packages a file uses, and which files use it) aren't read from the macros in this list. When a searched file calls one of them by its path, such as `tracing::info!(…)`, or has a `::` path, a `use` or an `extern crate` inside one, the list of file references is [partial](quickstart.md#partial): a reference can be missing. `rust-analyzer` can still add the calls and types in the checkout that it proves there, but the list stays `partial`. A rule check reports a path or import that isn't read neither as a deviation nor as unknown ([#1958](https://github.com/SquashMerge/trellis/issues/1958)).

**With `rust-analyzer`'s [resident server](quickstart.md#keep-evidence-fresh-with-a-resident-server),** caller and callee lists also include calls inside other macros and calls generated by macros, with these remaining limits:

- **Only the resident server finds them.** A manual `producer run` does not, nor does an automatic run that fell back to batch mode (Trellis warns that macro-written calls may be missing). With the resident server configured, Trellis follows a manual run with one automatic resident run unless the manual run used custom overrides such as `--cargo-features`.
- **Macro-generated functions are not listed as declarations,** so calls to them have no target ([#1690](https://github.com/SquashMerge/trellis/issues/1690)).
- **128 MiB per-run cap:** if the list of macro-written calls exceeds 128 MiB, the run falls back to batch mode and includes none of them ([#1849](https://github.com/SquashMerge/trellis/issues/1849)).
- **Rust reference answers are rarely `complete`,** because any file with an opaque macro counts as a possible gap regardless of the target queried ([#1789](https://github.com/SquashMerge/trellis/issues/1789)).

Sequence still treats **every** Rust macro as a boundary (even macros measured for call lists), showing `Opaque macro/unsafe/const boundary` — or a logging boundary (hidden by default) for recognized logging macros. See [Decision 0019](semantic-evidence/decisions/0019-rust-expression-macro-measurement.md).

### Rust files that several modules load

When a Rust file belongs to more than one module (for example via `#[path]`), `rust-analyzer` resolves calls in that file for one module only. Callers of a function reached through another module can therefore miss that call and still report `complete` ([#1819](https://github.com/SquashMerge/trellis/issues/1819)).

### JavaScript calls that run another file than the type checker picks

Trellis checks only for the indexed JavaScript file in the same directory, with the same base name and the matching suffix: `.js` or `.jsx` for `.ts` or `.tsx`, `.mjs` for `.mts`, `.cjs` for `.cts`. If the type checker picks a TypeScript target and the program runs JavaScript elsewhere, Trellis can count the call as proved to go to the TypeScript target. Examples: `foo.js` beside `foo/index.ts`, or a package whose `types` name `src/index.ts` and whose `main` names `lib/index.js`. The call can then be missing from the callers of the JavaScript function, although the status is `complete`, and a rule about either function can give the wrong answer ([#2005](https://github.com/SquashMerge/trellis/issues/2005)).

The check also covers only a JavaScript call into a TypeScript file. If `x.js`, `x.jsx`, `x.ts` or `x.tsx` are side by side, the program may run another one than the type checker picks for a call from TypeScript, or for a call into `x.js` beside `x.jsx`. The call then counts as proved for the wrong file ([#2062](https://github.com/SquashMerge/trellis/issues/2062)).

### Constructors with a quoted name

Trellis doesn't recognize a JavaScript or TypeScript constructor whose name is in quotes, `"constructor"() {}`. A call that creates such an object can be missing from a `complete` list of callers, and a rule that forbids calls of the class can say `conforms` ([#2005](https://github.com/SquashMerge/trellis/issues/2005)).

### Named function expressions in JavaScript and TypeScript

In `const load = function inner() { … }`, the calls belong to `inner`, and nothing links it to `load`. Callees of `load` are empty and callers stop at `inner`, and both answers can still say `complete` ([#1886](https://github.com/SquashMerge/trellis/issues/1886)).

### TypeScript without installed packages

Trellis runs `scip-typescript` in a copy of the checkout without the installed packages from `node_modules`. When a missing package provides an argument's type, TypeScript can treat the argument as `any` and select a different overload. Trellis can then show a wrong target as proven ([#2004](https://github.com/SquashMerge/trellis/issues/2004)):

```ts
import { limit } from "relay"; // a number in the installed package
class TextRange { open() {} }
class NumberRange { open() {} }
declare function range(from: string): TextRange;
declare function range(from: number): NumberRange;
range(limit).open(); // points to NumberRange.open with the package, to TextRange.open without it
```

Missing packages can also change what an import leads to:

- **Fallback lists:** with `"imports": { "#t": ["some-package", "./src/local.ts"] }` in `package.json`, `#t` can lead to `./src/local.ts` in Trellis, although it leads to `some-package` when that package is installed.
- **`declare module` patterns:** if the checkout and a package both declare a pattern such as `*.svg`, a use can point to the checkout's declaration in Trellis, and to the package's declaration when TypeScript also reads that package's types.

In JavaScript, `scip-typescript` can point a call through `const f = require("./f")` to the variable `f` instead of the function. This can happen with or without installed packages.

### Nested Cargo workspaces

A Cargo workspace inside the repository outside the root workspace is analyzed alone. `path` dependencies leading outside it are not resolved by `rust-analyzer`, so calls across them get no semantic target. At most 16 nested workspaces are covered per run; the rest stay syntax-only ([#1636](https://github.com/SquashMerge/trellis/issues/1636)).

### Large files

Source files over 2 MiB (the default `--max-file-bytes`) are not read, and producers see only a placeholder. Their declarations, calls, and references are missing from both syntax and semantic evidence ([#1746](https://github.com/SquashMerge/trellis/issues/1746)).

### Files that the evidence leaves out

A call into a file that the producer left out, for example because `tsconfig.json` doesn't include it, may have no proven target. `callers` can then list it as unproven, and a rule that forbids it can say `unknown` ([#1982](amendments/mcp-readonly-pilot-contract/1982-external-may-be-ours.md), with its limits). To get the target, let the producer's project include the file.

### Python calls with more than one target

With Pyrefly, a call on an un-narrowed union receiver or through a module name rebound after definition may be imported as resolved to only one possible target:

- For `def f(x: A | B): x.method()`, Pyrefly's SCIP index emits only `A#method().`; Trellis shows `A.method` and misses `B.method`. Because method calls are `dynamic` dispatch boundaries, Sequence shows that one target without expanding through it.
- For a module defining `def g()` and later running `g = f`, a call to `g()` inside a function resolves to `def g` even though runtime calls `f`. Because a rebound-name call is `direct`, Sequence follows it into `def g`.

Trellis imports what Pyrefly emits; the index carries no second target (#1559). `isinstance`-narrowed receivers resolve correctly. By owner ruling (2026-12-08) this is a documented limit, reported upstream as [pyrefly-org/pyrefly#5925](https://github.com/pyrefly-org/pyrefly/issues/5925) and pinned by the [ambiguous-call fixture](../tests/fixtures/producers/python-ambiguous/README.md).

### Class relationships

Classes shows declarations, fields, and methods, but draws **no inheritance or implementation edges** in any language and reports `No proven class relationships`. `extends`, `implements`, and derives stay as unverified syntax, and type names stay as hints. Semantic class edges are [open work (#512)](https://github.com/SquashMerge/trellis/issues/512).

### Sequence diagrams are not traces

Sequence shows static possible paths from source, not runtime execution. Drawn paths may never execute, and dynamic calls may have targets Sequence cannot show.

To keep diagrams readable, three call kinds are hidden by default as *incidental*:

- **External calls** resolved into the standard library or another package.
- **Logging calls** matched by name (such as `logger.info(...)`, `console.log(...)`, Rust `info!`) — a naming rule, not proof of no side effects, so custom wrappers with matching names are also hidden.
- **Trivial accessors** with a verified target whose body only returns or sets a field (requires semantic evidence).

Calls that may return early stay visible. **Show all steps** restores admitted detail and incidental calls; **Show calls** returns to the calls-first view. Neither recovers calls omitted by backend step limits (long methods stop at a step limit with a warning).

### Semantic evidence after an upgrade

**An upgrade that creates the index again loses the type checker evidence** until the producer has run again or you import a current artifact ([#2170](https://github.com/SquashMerge/trellis/issues/2170)). That happens whenever the index schema changes, as from 0.2.4 to 0.3. Trellis tries to import the last successful `producer run` again, but refuses it, because the run belongs to a revision of the old index.

The import can work if the upgrade keeps the index, or if the same `trellis` executable builds it again, for example after damage. The files, the project settings, the toolchain and the producer must be unchanged. A refused import or missing inputs leave a typed **semantic evidence needs re-import** reason across status, web app, and MCP. Trellis re-runs the producer automatically only if you opted into [automatic re-runs](#automatic-re-runs).

- Upgrading from older versions that deleted successful run inputs requires one fresh re-import for each previously covered language; languages that never had a producer stay `not_configured`.
- There is no old-index migration. At most one successful run's inputs are retained per producer in place, and GC may remove them (this is not an archive). See [Upgrading Trellis](producers.md#upgrading-trellis).

### Automatic re-runs

Automatic producer re-runs ([producers guide](producers.md#automatic-re-runs)) have these limits:

- **Off by default:** requires both `.trellis/producers.toml` and an approval written by a successful manual `producer run`. A missing approval, a changed toolchain, or a replaced checkout requires a new manual run.
- **Batch runs are expensive:** without a [resident server](quickstart.md#keep-evidence-fresh-with-a-resident-server), an automatic run builds or analyzes the whole checkout, with the producer's own CPU, memory, and disk use, and publishes a new revision per import.
- **Cadence floor and start-only gates:** `minIntervalSecs` cannot be below `60` (`5` with `resident = true`). Starts are deferred on battery or when 1-minute load >= CPU count (ignored if unreadable; checked at start only).
- **Manifest changes trigger every producer:** changing any hashed manifest, lockfile, project config, or ignore file (such as `Cargo.toml`, `package.json`, `tsconfig.json`, `.gitignore`) marks every producer with an imported run due, regardless of language (#1327).
- **Memory limit misses compressed RAM on macOS:** macOS compressed memory is not counted by the bound, so a producer on a busy Mac can exceed its limit while `producer status` reports a lower figure ([#1847](https://github.com/SquashMerge/trellis/issues/1847)).
- **Manual CLI overrides are not saved:** automatic runs re-derive project settings from files; manual flags such as `--cargo-features` are not stored in the approval.
- **Rate limit and back-off survive restarts** (restored from the newest automatic run record unless count retention pruned it).
- **Pre-record failures are only remembered in memory:** failures before a run record is written (refused plan prep, pre-start errors, thread-spawn failure) are retried once per checkout reactivation at an unchanged head (cheap, starts no producer).
- **Reads pause briefly during import commits:** producer execution does not block reads, and imports write in short transactions ([#995](https://github.com/SquashMerge/trellis/issues/995)). Readers wait out each short `COMMIT` and answer from the previous revision until the import is published. A transaction that spills holds readers out until its `COMMIT`; an MCP call that can't outlast it answers the retryable `rebuild_in_progress`. The index remains on SQLite's rollback journal ([#210](https://github.com/SquashMerge/trellis/issues/210), [#905](https://github.com/SquashMerge/trellis/issues/905)).
- **Web app shows committed labels only:** scheduled/running **catching up** appears in `trellis status`, `producer status`, and MCP, not in browser views.

## Producers and project settings

### Producer versions

Trellis accepts only one exact version of each [producer](quickstart.md#install-the-producers). Producers are never bundled and never installed automatically. `trellis producer doctor` reports status and `trellis producer install <producer>` runs the pinned command only on explicit request (#880), with these exclusions:

- **Prerequisites are never installed:** Node, npm, JDK, `curl`, `rustup`, the pinned Rust toolchain, and `gradle`/`mvn` (for trusted Java runs without an executable wrapper) are yours to install; missing prerequisites fail with `prerequisite_missing`.
- **Shims stay `unverifiable`:** version-manager shims (`mise`, `asdf`, `pyenv`) still fail if they come first on `PATH` after install.
- **`PATH` is never edited:** `scip-java` and `pyrefly` install to `~/.local/bin`; add it to `PATH` yourself if `doctor` warns.

`scip-java` is verified by exact file hash, so launchers built another way (such as `coursier bootstrap`) are refused even at `0.14.2`: only upstream's release launcher matches. Upstream `scip-java` 0.14.2 reports version `0.0.0-SNAPSHOT`, which is what Trellis records.

**Trusted Java runs build directly in your checkout** ([#1528](amendments/local-topology/1528-trusted-java-in-checkout.md)):

- **Sees what your own build sees:** the build runs your build logic with access to the whole checkout, `.git` included.
- **Runs `clean` in place:** `scip-java` runs Gradle `clean` or Maven `clean verify`, deleting and rebuilding existing outputs and writing `build/`, `target/`, `.gradle/`, and any configured `buildDir` in your checkout.
- **Wrapper checks:** executable `gradlew`/`mvnw` is used when present (missing `gradle/wrapper/gradle-wrapper.jar`, `gradle-wrapper.properties`, or `.mvn/wrapper/maven-wrapper.properties` refuses the plan); non-executable wrappers are ignored in favor of `gradle`/`mvn` on `PATH`.
- **Concurrent edits and builds:** editing an indexed file during a run ends `stale_basis` (an edit undone before finish goes unnoticed, unless Trellis has indexed it by then). Gradle lock contention fails with `producer_failed: build_tool_busy`; concurrent Maven builds can fail each other. Generated sources written outside build output directories (for example under `src/`) that the index doesn't hold fail the import as unlisted documents.
- **Freshness gaps:** only indexed sources, root `pom.xml`/`build.gradle(.kts)`/`settings.gradle(.kts)`/`gradle.properties`, and module build files above Java sources are freshness inputs. **Edits confined to `buildSrc`, root `gradle/`, `.mvn`, wrapper scripts, resources, or code-generator inputs do not mark Java evidence stale or trigger automatic re-runs; re-run `trellis producer plan` and `run` manually.**
- **Groovy `build.gradle` parsing limit:** Gradle toolchain and custom `buildDir` are read as text; any `/` in Groovy code outside comments and ordinary strings (including slashy strings and division) disables both, falling back to `JAVA_HOME` or the first JDK on your `PATH`, and to `build/` and `target/` as the only build outputs.

### TypeScript workspace packages

With a captured root `tsconfig.json` or `jsconfig.json` selected, Trellis also tries declared workspace packages whose own captured `tsconfig.json` is not already an authored project. **Authored projects** are the chosen root and the projects its `references` reach. A generated config does not try additional packages. Trellis still does not pass scip-typescript's workspace flags; these trials alone don't link imports of other workspace packages by name (see the next section for Yarn). Structural import resolution still resolves workspace packages ([#773](https://github.com/SquashMerge/trellis/issues/773)). See the [workspace-package contract (#1873)](amendments/producer-provisioning/1873-package-projects.md).

A captured config or manifest over 16 MiB anywhere in the checkout stops scip-typescript if the run would put it in its worktree: with `capture_unavailable`, or already with `producer_config_unresolved` if Trellis must read it to choose the project. `--ts-project generated` leaves the root config out, so one over the limit doesn't stop that run.

- **Declared members only:** Trellis reads `workspaces` in root `package.json` (an array, or an object with a `packages` array) and `packages` in `pnpm-workspace.yaml`, matching captured folders with a captured `package.json`. Undeclared folders are not tried as additional projects, though authored projects can still cover them. The pnpm reader supports a bounded YAML subset, not anchors, aliases or arbitrary YAML. If the declaration cannot be read, no additional package is tried and the plan explains why.
- **Overlap and ownership:** authored projects run first, with the same documents and order as without package projects. Among authored projects, the first document scip-typescript emits in depth-first `references` order wins. Additional packages use their own compiler options and add only their own files, excluding nested workspace members, authored root files (even ones that produced no document), and files already added by that package. An unusable manifest or config does not give a member's files to its parent or another package. Package presets are added only after the authored phase, so they cannot retarget authored calls.
- **Package references:** captured `tsconfig.json` or `tsconfig.<name>.json` references within the same member run first, once each. References to other members are ignored, even when those members have no config. An outside, nonmember or uncaptured reference skips the whole package with `reference`.
- **Identity skips:** scip-typescript identifies code by package name, version and path. Trellis skips an additional package with `identity` if its definitions, uses or relationships mention a name/version pair shared by two package folders of captured JS/TS files, or by one of those and an outside file a project has read, such as TypeScript's library. Files without documents count too. Missing names and versions follow scip-typescript's rules; empty values are not missing. Outside files affect the current and later packages from their first read. Calls into skipped packages can remain unproven, so missing targets or callers do not prove absence of uses, and rules can answer `unknown`.
- **Bounded trials:** only the first 256 eligible package paths are reserved; a planning skip does not free a slot for a later package. Planning and execution together try at most 256 distinct package configs, including failed reads. Exceeding a package bound skips the whole package with `limit`.
- **Skipped output and reports:** a skipped package contributes none of its additional documents. Plan and run reports give all skip totals but detail only the first 20 skipped paths, with at most 200 characters each. Reasons are `config`, `reference`, `preset`, `identity`, `limit` and `failed`. Fatal output, time, memory or size failures reject the run rather than admitting partial evidence; earlier evidence stays selected.
- **Batch only:** a run that tries any package uses a full batch, not resident deltas, even if no package adds documents. This also applies to automatic runs and is reported as `package_projects_require_batch`. Root project references still require batch mode (`resident: project references unsupported`). With no package candidates, the existing root-project behavior is unchanged.

### Calls between Yarn workspace packages

In a Yarn workspace with `nodeLinker: node-modules`, a scip-typescript run can resolve an import that names another package of the checkout, so calls into that package get a target. It needs a captured root `yarn.lock` of schema 6, 8, 9 or 10, and scip-typescript 0.4.0 with TypeScript 5.9.3. The plan says whether links are on, and if not, why. See the [workspace-links contract (#1978)](amendments/producer-provisioning/1978-workspace-links.md).

- **Not covered:** npm and pnpm ([#1996](https://github.com/SquashMerge/trellis/issues/1996)), Yarn's Plug'n'Play, and links that need a file that isn't captured, such as a built file under `dist` ([#1997](https://github.com/SquashMerge/trellis/issues/1997)). A root `tsconfig.json` that extends a config in a workspace package doesn't get that config through a link.
- **Assumes a full install:** Trellis trusts the captured lockfile. It doesn't look at the installed packages, and doesn't notice a partial install, a package that a plugin or an install script changed, or links on disk that were changed after the install.
- **Refused imports:** if Trellis can't prove which file a full install would choose, the import is resolved as without links. The run report counts these imports by reason and shows at most 20. A refused import doesn't prove that there is no target. One reason is a manifest in the package whose entry paths could lead out of it, or that isn't strict JSON. A target in `exports` with more than one `*` also counts as such a path.
- **Wrong overloads:** an import that stays unresolved can make TypeScript choose another overload or fallback. With links, a call that had no target before can then get a wrong one ([#2004](https://github.com/SquashMerge/trellis/issues/2004)).
- **Deeply nested manifests:** a `package.json` with thousands of nested levels can overflow TypeScript's parser. Trellis refuses a link that leads straight to one. If a linked file reaches one through a relative import, scip-typescript ends with exit code 1 and no report, and the run gives no evidence. Earlier evidence stays selected.
- **Full runs only:** a run with links is always a full batch run, so each edit needs one. A change only in `.yarnrc.yml` or in a nested lockfile is seen by the next plan and starts no automatic run.

### TypeScript configs shared through npm

Producer worktrees do not copy the checkout's installed `node_modules`. When root `tsconfig.json` `extends` an npm package (such as `@sindresorhus/tsconfig`), Trellis supplies that config from the checkout's `node_modules` ([#799](https://github.com/SquashMerge/trellis/issues/799)). If dependencies are not installed, Trellis falls back to its generated tsconfig (listed under `omitted`), so repository compiler options do not apply. Supplying config presets does not supply other installed packages' types. See [scip-typescript project config](semantic-evidence/producer-provisioning.md#scip-typescript-project-config).

For additional workspace packages:

- **Presets must be usable:** npm presets are resolved from the config that names them, including captured base configs outside the member. npm lookup uses the real config location; relative paths keep their lexical location. A missing, invalid or conflicting preset, or a preset that is itself a workspace package, skips that package with `preset` instead of falling back to a generated project. Identical supplied files at the same destination coalesce; conflicting bytes skip the later package without changing earlier packages.
- **Preset limits:** each package can read at most 16 preset files and inspect 256 paths, with at most 256 KiB per preset file. Captured base configs do not count against the preset-file limit. All supplied package files, generated configs included, must fit within 16 MiB in total; exceeding these limits skips a whole package with `limit`.
- **Preset-only edits do not refresh evidence:** a preset change before manual plan acceptance requires a new plan; after acceptance the run uses its prepared files. A change confined to an installed preset neither marks evidence stale nor triggers an automatic run. Re-run manually to pick it up.

### Project settings a producer plan does not read

A producer plan reads settings from repository files ([#717](https://github.com/SquashMerge/trellis/issues/717)), with these limits (see [Project settings](semantic-evidence/producer-provisioning.md#project-settings)):

- **Non-standard authored `references` names:** a `references` entry must point to a directory containing `tsconfig.json`, that file, or `tsconfig.<name>.json`. Other file names — and referenced projects whose `extends` names an npm package — refuse the plan (use `--ts-project generated` to bypass).
- **Entry-only `files` widening:** a project listing entry files in `files` is widened to every source under its directory rather than its import closure (files imported from outside its directory are missed; unimported files under its directory are included). `files` inherited through `extends` is not widened. A low share of indexed files shows as the [coverage warning](semantic-evidence/producer-provisioning.md#project-settings).
- **Members of object literals and unnamed types:** scip-typescript makes up names for them, and one name can mean different code. Trellis doesn't use such a name to prove a target or to rule one out, with or without additional workspace packages ([#1979](amendments/producer-provisioning/1979-numbered-names.md)). So a call of a member of an unnamed type, such as `size` in `type Shape = { area: { size(): number } }`, stays listed as unproven. If Trellis didn't measure a use of such a name, the use counts as a gap of its file. `coverage.uncertainUses` counts scip-typescript's records of such uses. In got, 460 of 7,908 calls with a target in the checkout lose it this way, in hono 17 of 13,456, and in express none.
- **Authored projects with shared package identities:** the additional-package identity check does not make authored output unique. scip-typescript names code by package and path, so two packages with the same name and version, or without a name, can share names. A use can have candidates in both packages. It has no target if Trellis dropped a definition of the name, or if the kept output defines it in both packages and only one has a measured declaration that fits ([#1995](amendments/producer-provisioning/1995-names-in-several-files.md)). It can still point at the wrong package if scip-typescript didn't write a definition, or if only a later copy of a file has it.
- **`declare module` blocks without a root config:** Trellis's generated config makes one project of the whole checkout, so Trellis applies a block `declare module 'x'` only in the package that holds it. An import that needs a block of another package stays unproven. Patterns such as `*.svg` still apply everywhere, and with another scip-typescript or TypeScript than 0.4.0 and 5.9.3 every block does ([#2058](amendments/producer-provisioning/2058-ambient-modules.md)).
- **Module augmentation:** when only one of several projects adds declarations to a module, the documents of the other projects don't know them, and a use can miss a target or point at only some of the declarations.
- **Per-command tsconfig override:** `--ts-project` applies only to manual `plan`/`run`; `.trellis/producers.toml` cannot specify a tsconfig for automatic runs.
- **`rust-analyzer.toml`:** `rust-analyzer scip` 1.99.1 ignores it (probed 2026-11-10 on 1.98.1 and 2026-11-28 on 1.99.1), so Trellis does not capture or hash it. Cargo features come from the manifests or from `--cargo-features`.
- **Python virtual environments:** plans do not detect or activate `.venv`.

## Performance

Large repositories can take minutes to index and import. Time, memory, and storage targets have **not** been measured on the current code ([#1551](https://github.com/SquashMerge/trellis/issues/1551)).

These are **historical measurements**, not a benchmark of the current release ([corrected 2026-10-31 campaign](https://github.com/SquashMerge/trellis/issues/61#issuecomment-6539835295), commit `516442d0`, synthetic four-language repos on Apple M5 Pro / 64 GB, covering full native indexing, semantic import, and publication, excluding producer execution and embedding work):

| Repository | Median total | Target | Peak daemon RSS | Steady index size |
| --- | ---: | ---: | ---: | ---: |
| 100 files, 1.6 MB | **5.39 s** | 2 s | 625 MB | 0.12 GB |
| 1,000 files, 16 MB | **56.3 s** | 30 s | 1.23 GB | 1.24 GB |
| 10,000 files, 128 MB | **309.6 s** | 180 s | 2.30 GB | **6.45 GB** |

All three missed their time targets, and 10,000 files exceeded the 4 GiB steady-index limit. The storage-to-canonical-evidence ratio was **not measured** (denominator undefined). The earlier `20261031b` campaign was contaminated by search embedding work and is invalid.

The [owner's macOS memory ruling](https://github.com/SquashMerge/trellis/issues/61#issuecomment-6543241975) gates on lifetime peak physical footprint rather than RSS; SMALL observed ~485 MB (within the 512 MiB limit, with little headroom). [#511](https://github.com/SquashMerge/trellis/issues/511) also records a 2026-11-01 dogfood observation of 2.31–2.93 GiB idle daemon RSS after imports (neither a gate measurement nor an idle budget guarantee).

### Edits after a large semantic import

Trellis publishes native results first and catches semantic evidence up in the background ([native-first publication, #668](https://github.com/SquashMerge/trellis/pull/668)). Reads stay available with explicit older-basis, catching-up, and needs-re-import labels, but **catch-up time is not bounded**. Re-running a producer is a separate, much longer step.

In a 2026-11-05 loaded-host dogfood run on a copy of Trellis with Rust and JavaScript imported, native results were readable in mostly 1–3 s; median semantic catch-up was ~32 s on the first edit after daemon start, 9–13 s on later edits, and ~113 s on a `Cargo.toml` edit on a fresh daemon (peak RSS 3.6–7.4 GiB, up to 2× run-to-run variance). These are observations, not a benchmark or latency guarantee; see [0.1.0 release notes](release-notes-0.1.md#catch-up-performance).

After an edit, Trellis can often reuse what the edit didn't touch (*witnessed catch-up*). In these cases it joins everything again, which takes longer:

- **Most Rust edits:** you edit one of the producer's documents while another, unchanged one has a native `reference` gap.
- **What the import covers:** delta selections and batches with several artifacts.
- **Changed inputs:** the producer, source set, toolchain, dependencies, or capture options.
- **The original import is missing or was released.**

## Platforms and setup

### Supported platforms

- ARM64 macOS 14 or later (with Metal for local semantic search).
- x86-64 and ARM64 Linux with glibc 2.31 or later (CPU-only).

No builds exist for Intel macOS, Windows, or musl Linux. Release binaries are not signed or notarized.

### Local and single-user

Trellis runs for one OS user on one machine. The web app listens on loopback only (non-loopback addresses are refused), and the daemon is per user. It is not a shared server and is not built for many simultaneous clients.

### Search model download

The embedding model is **not bundled**. Only explicit `trellis model install` downloads the pinned weights; startup and search never download them. Without a ready model, `trellis_search` still returns lexical results. Installing the model does not reconfigure a running daemon, and background vector coverage takes time after restart. See [Local semantic-search model and vector cache](semantic-search-local-cache.md).

## Not included

- Connecting to remote machines over SSH.
- Embedded Herdr terminal panes inside Trellis.
- Design handoff.
- Drawn class inheritance/implementation edges ([#512](https://github.com/SquashMerge/trellis/issues/512)).

These are not promises for the next release.
