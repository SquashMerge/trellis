# Known limitations

What Trellis doesn't do yet. If you're new to Trellis, start with the [quickstart](quickstart.md).

## Performance

Large repositories can take minutes to index and import. The time, memory and storage targets have not been measured on the current code; that is [#1551](https://github.com/SquashMerge/trellis/issues/1551).

These are **historical measurements**, not a benchmark of the current release: the [corrected 2026-10-31 campaign](https://github.com/SquashMerge/trellis/issues/61#issuecomment-6539835295), on commit `516442d0`, using synthetic four-language repositories and the Apple M5 Pro / 64 GB reference host. Times cover full native indexing, semantic import and publication, but exclude producer execution and search embedding work.

| Repository | Median total | Target | Peak daemon RSS | Steady index size |
| --- | ---: | ---: | ---: | ---: |
| 100 files, 1.6 MB | **5.39 s** | 2 s | 625 MB | 0.12 GB |
| 1,000 files, 16 MB | **56.3 s** | 30 s | 1.23 GB | 1.24 GB |
| 10,000 files, 128 MB | **309.6 s** | 180 s | 2.30 GB | **6.45 GB** |

All three missed their time targets; the largest also exceeded the 4 GiB steady-index limit. The storage-to-canonical-evidence ratio was **not measured** because its denominator was not defined. The earlier `20261031b` campaign was contaminated by search embedding work and is not valid evidence.

The [owner's macOS memory ruling](https://github.com/SquashMerge/trellis/issues/61#issuecomment-6543241975) uses lifetime peak physical footprint, not RSS, for the gate. SMALL's observed footprint was about 485 MB, within the 512 MiB limit but with little headroom. [#511](https://github.com/SquashMerge/trellis/issues/511) also records a separate 2026-11-01 dogfood observation of 2.31–2.93 GiB idle daemon RSS after imports. That is not the synthetic gate's memory measurement or a guaranteed idle budget.

### Edits after a large semantic import

Trellis publishes native results first and catches semantic evidence up in the background ([native-first publication, #668](https://github.com/SquashMerge/trellis/pull/668)). Reads stay available, and responses label older-basis, catching-up and needs-re-import evidence until catch-up finishes. Catch-up time is **not bounded**. A producer's own re-run, which you start or which [automatic re-runs](#automatic-re-runs) start, is a separate and much longer step.

In a 2026-11-05 dogfood run on a copy of the Trellis checkout with Rust and JavaScript imported, native results were readable in mostly 1–3 s. Median semantic catch-up was about 32 s for the first edit after daemon start, 9–13 s for later edits, and about 113 s for a `Cargo.toml` edit on a fresh daemon, with peak RSS of 3.6–7.4 GiB. The host load was not controlled and single runs varied up to 2×. These are observations from a loaded host, not a controlled benchmark or a latency guarantee. See the [0.1.0 release notes](release-notes-0.1.md#catch-up-performance).

An eligible `producer run` import uses witnessed catch-up only while its inputs and witness eligibility hold. Multi-artifact batches; changed producer, source set, toolchain, dependencies or capture options; and a missing or released original import still take a full semantic rejoin.

## Evidence

### What `complete` leaves out

A `complete` answer about calls accounts for every call that Trellis can see by name. Some uses have no such name, and don't make the answer `partial`. `completeness.limits` lists them with every answer:

- **For callers:** aliases, function values, re-exports, dynamic dispatch, implicit calls and procedural macros.
- **For callees:** function values, dynamic dispatch, implicit calls and procedural macros.

**0 callers in a `complete` answer doesn't prove that a function is unused.** Search the repository's text for its name. That also finds calls that Trellis misses in a [Rust file that several modules load](#rust-files-that-several-modules-load). Trellis's own reference answers don't replace that search: they are about files, not single functions, and leave out uses within the same file, such as a callback passed on where it is defined.

A function can be in use even if its name appears nowhere else:

- it is reached through a trait or an interface, or the language calls it, such as Rust's `Drop` and `Display` or Python's `__iter__`;
- an attribute or a macro uses it, or builds its name;
- it is public or exported, and called from outside the repository.

### Rust macros

**From your source alone,** Trellis doesn't expand macros. It parses the arguments of this fixed list and measures calls inside them:

`assert`, `assert_eq`, `assert_ne`, `debug_assert`, `debug_assert_eq`, `debug_assert_ne`, `dbg`, `eprint`, `eprintln`, `format`, `format_args`, `panic`, `print`, `println`, `todo`, `unreachable`, `vec`, `write`, `writeln`, plus `anyhow`, `bail` and `ensure` from `anyhow`. It also measures:

- **`trace!`, `debug!`, `info!`, `warn!` and `error!`** from `tracing` or `log`, when the first argument is the format string. Forms with fields, such as `info!(user = id(), "…")`, or with `target:`, `parent:` or `name:` stay opaque.
- **The first argument of `matches!`,** but not its pattern or guard.

Everything else stays opaque, including `json!`, your own macros, macro definitions, and attributes. Format strings that name arguments, and named-argument names, also remain gaps inside the measured macros; an argument list that cannot be parsed within the bounds stays opaque. These gaps can make a file [partial](quickstart.md#partial).

**With rust-analyzer's [resident server](quickstart.md#keep-evidence-fresh-with-a-resident-server),** the lists of a function's callers and callees also include calls inside other macros and calls that a macro writes itself. These limits remain:

- **Only the server finds them.** A manual `producer run` doesn't, and neither does an automatic run that couldn't use the server; after such an automatic run, Trellis says that calls written by macros may be missing. With the server set up, Trellis follows a manual run with an automatic one that adds them, unless the manual run used other settings, such as `--cargo-features`.
- **Functions that a macro creates aren't listed as declarations,** so calls to them have no target ([#1690](https://github.com/SquashMerge/trellis/issues/1690)).
- **Large repositories can pass a size limit.** The list of macro-written calls may take 128 MiB per run. Past that, the run falls back to the normal command and has none of them ([#1849](https://github.com/SquashMerge/trellis/issues/1849)).
- **Reference answers for Rust are rarely `complete`,** because any file with an opaque macro counts as a possible gap, whatever you asked about ([#1789](https://github.com/SquashMerge/trellis/issues/1789)).

Sequence still treats **every** Rust macro as a boundary, including the macros whose calls are measured for call results. It shows an `Opaque macro/unsafe/const boundary`. Recognized logging macros instead show a logging boundary, which is [hidden by default](#sequence-diagrams-are-not-traces). See [the macro decision](semantic-evidence/decisions/0019-rust-expression-macro-measurement.md).

### Rust files that several modules load

A Rust file can belong to more than one module, for example through `#[path]`. rust-analyzer resolves the calls written in it for one of those modules only. The callers of a function that such a file reaches through another module can therefore miss that call and still say `complete` ([#1819](https://github.com/SquashMerge/trellis/issues/1819)).

### Nested Cargo workspaces

A Cargo workspace inside your repository, but outside the root workspace, is analysed alone. A `path` dependency that leads out of it isn't resolved, so calls through that dependency get no semantic target from rust-analyzer. A run covers at most 16 of them; the rest keep syntax evidence only ([#1636](https://github.com/SquashMerge/trellis/issues/1636)).

### Large files

A source file over 2 MiB isn't read, and a producer sees only a placeholder for it. Its declarations, calls and references are missing from both kinds of evidence ([#1746](https://github.com/SquashMerge/trellis/issues/1746)).

### Class relationships

Classes shows declarations, fields and methods. It draws no inheritance or implementation edges, in any language, and says `No proven class relationships`. `extends`, `implements` and derives are kept only as unverified syntax, and type names stay as hints. Drawing edges from proven semantic relationships is [open work (#512)](https://github.com/SquashMerge/trellis/issues/512).

### Python calls with more than one target

With Pyrefly, a call on an un-narrowed union receiver, or through a module name rebound after its definition, may be imported as resolved to only one of its possible targets. For `def f(x: A | B): x.method()`, Pyrefly's SCIP index gives the `method` occurrence the single symbol `A#method().`, so Trellis shows the call resolved to `A.method` only; `B.method` is missing. For a module that defines `def g()` and later runs `g = f`, a call to `g()` inside a function resolves to the `def g`, although once the module has loaded it runs `f`. Trellis imports what the index says; the index carries no second target to import (#1559).

A method call resolved this way is still a `dynamic` dispatch boundary: Sequence shows the one target but doesn't expand through it. A call through a rebound name is `direct`, so Sequence does follow it into the `def`. An `isinstance`-narrowed receiver is resolved correctly. By owner ruling (2026-12-08) this is a documented limit rather than worked around, reported upstream as [pyrefly-org/pyrefly#5925](https://github.com/pyrefly-org/pyrefly/issues/5925). It is pinned by the [ambiguous-call fixture](../tests/fixtures/producers/python-ambiguous/README.md), which fails if any other kind of call is resolved to one of several targets.

### Syntax only until imported

Every language has syntax evidence only until you [import semantic evidence](quickstart.md#5-add-semantic-evidence). For Java and Python this matters most, because many of their calls go through objects whose type syntax alone can't determine. A call without a verified target stays labelled and isn't followed.

Trellis doesn't index `.jsx`.

### Semantic evidence after an upgrade

An index rebuild does not make retained producer evidence fresh by itself. Trellis tries the last successful `producer run` batch again through normal validated import. Missing inputs, a changed native capture or incompatible producer pins leave a typed **semantic evidence needs re-import** reason in status, the web app and MCP. Trellis runs the producer by itself only if you opted in to [automatic re-runs](#automatic-re-runs).

The first upgrade onto this behavior needs re-import because previous versions deleted successful run inputs. This applies only to languages a producer covered (a successful `producer run` or a configured pickup); a language that never had a producer stays not configured. There is no old-index migration. Only one successful run's inputs are retained per producer, in place, and GC may remove them. This is not an artifact archive. See [upgrade recovery](quickstart.md#upgrading-trellis).

### Stale evidence after edits

Semantic evidence is tied to one version of the checkout's files in the producer's languages. After an edit to an indexed file, the changed file's evidence is stale. Every other file's evidence from the producers that cover that file's language is [possibly stale](quickstart.md#stale-and-possibly-stale) until you re-import. An edit in another language leaves a producer's evidence fresh: a `.py` edit doesn't affect rust-analyzer's evidence (#1327). An edit to a manifest, lockfile, project config or ignore file makes every producer's evidence possibly stale. Sequence falls back to syntax, and possibly stale calls aren't followed. Trellis re-runs a producer by itself only if you opted in to [automatic re-runs](#automatic-re-runs). With `producer pickup`, it only re-imports a file that has changed.

### Automatic re-runs

Automatic producer re-runs ([quickstart](quickstart.md#automatic-re-runs-optional)) have these limits:

- **Off by default.** Nothing starts until you enable a producer in `.trellis/producers.toml` and one manual run of it has imported. A missing, changed-toolchain or replaced-checkout approval needs a new manual run.
- **A run without a [resident server](quickstart.md#keep-evidence-fresh-with-a-resident-server) is expensive.** It is the same run a manual `producer run` makes: a build or analysis of the whole checkout, with the producer's own CPU, memory and disk use, and one more published revision per import.
- **A 60-second floor and two gates.** `minIntervalSecs` cannot be set below 60 (5 with `resident = true`), and a start is skipped on battery or at a load at or above the CPU count. Where the power state or load can't be read, the gate doesn't apply. The gates are checked at start only.
- **A manifest change makes every producer due.** A change to a manifest, lockfile or project config (the root and nested inputs Trellis hashes, such as `Cargo.toml`, `package.json`, a `tsconfig.json` or a `.gitignore`) makes every producer with an imported run due, whatever language the file belongs to, because those inputs are compared checkout-wide (#1327).
- **The memory limit can miss memory on a busy Mac.** macOS compresses memory that hasn't been used recently, and the limit doesn't count it. A producer can then use more than its limit, and `producer status` shows too low a figure ([#1847](https://github.com/SquashMerge/trellis/issues/1847)).
- **Manual overrides aren't used.** Automatic runs re-derive settings from your project's files; options such as `--cargo-features` that you passed to a manual run are not stored in the approval.
- **The rate limit and the failure back-off survive a restart.** They are restored from the producer's newest automatic run record, and lapse only if count retention has pruned it.
- **Some failures are remembered only for the checkout runtime's lifetime, until the checkout is reactivated.** A failure that happens before a run record is written (a refused plan preparation, an error before the run starts, a thread that could not start) is not saved. Each time the checkout is reactivated, Trellis tries it once more at an unchanged head; the attempt is cheap and starts no producer.
- **Reads pause briefly while an import publishes.** The producer phase of a run doesn't hold the index: reads answer from the previous revision. The import then writes its rows in short transactions and publishes them in one small one ([#995](https://github.com/SquashMerge/trellis/issues/995)); readers of the previous revision wait out each short COMMIT and answer from the previous revision until the publication commits. A transaction that still spills holds readers out until its COMMIT; an MCP call that cannot outlast it answers the retryable `rebuild_in_progress`. The index stays on SQLite's rollback journal ([#210](https://github.com/SquashMerge/trellis/issues/210), [#905](https://github.com/SquashMerge/trellis/issues/905)).
- **Browser views show committed labels only.** The web app doesn't show the scheduled or running **catching up** label; `trellis status`, `producer status` and MCP do.

### Sequence diagrams are not traces

Sequence shows static possible paths from the source, not what happened in a run. A path on the diagram may never execute, and a dynamic call may have targets that it can't show.

To keep diagrams readable, some calls are hidden as *incidental*:

- **External calls:** calls resolved into the standard library or another package.
- **Logging:** calls that look like logging by their name, such as `logger.info(...)`, `console.log(...)` and Rust `info!`. This is a naming rule, not proof that the call has no effects, and it also hides your own wrapper with such a name.
- **Trivial accessors:** calls with a verified target whose body only returns or sets a field. These need semantic evidence.

A call that may return early always stays visible. **Show all steps** restores admitted detail and incidental calls; **Show calls** returns to the calls-first view. This does not recover calls omitted by backend limits.

Diagrams are also bounded: long methods stop at a step limit, with a warning that says so.

## Platforms and setup

### Supported platforms

- ARM64 macOS 14 or later, with Metal for local search.
- x86-64 and ARM64 Linux with glibc 2.31 or later. CPU only.

There's no build for Intel macOS, Windows or musl Linux. Binaries aren't signed or notarized.

### Local and single-user

Trellis runs for one user on one machine. The web app listens on loopback only and refuses other addresses, and the daemon is per user. It isn't a shared server, and it isn't built for many simultaneous clients.

### Search model download

The embedding model is **not bundled**. Only an explicit `trellis model install` downloads the pinned weights; startup and search never fetch them. Without a ready model, search still returns lexical results. Installing the model does not reconfigure a running daemon, and vector coverage can take time after startup. See [local model setup and restart instructions](semantic-search-local-cache.md).

### Producer versions

Trellis accepts only one exact version of each [producer](quickstart.md#install-the-producers). Producers are never bundled, and Trellis never installs one on its own: not the daemon, `producer plan`, `run` or `pickup`, or an automatic run. `trellis producer doctor` reports what is missing, and `trellis producer install <producer>` runs the one pinned install command only when you ask (#880). It does not cover:

- prerequisites: Node, npm, a JDK, `curl`, `rustup` and the pinned Rust toolchain are yours to install, and for a trusted Java run without an executable Gradle or Maven wrapper script in the checkout, `gradle` or `mvn`; `producer install` refuses with `prerequisite_missing` without them;
- other versions or install methods, and shims: a version-manager shim stays `unverifiable` after an install, because the shim still comes first on `PATH`;
- your `PATH`: npm and rustup put the launcher where they always do, and `scip-java` goes to `~/.local/bin/scip-java`. If that folder isn't on your `PATH`, doctor's hint says so, and you add it yourself.

`scip-java` is checked by file hash, so a launcher built another way, for example with `coursier bootstrap`, is refused even at the right version: only upstream's release launcher matches. scip-java 0.14.2 reports its version as `0.0.0-SNAPSHOT`, an upstream packaging defect, so that is the version Trellis records for its runs.

A trusted Java run builds in your checkout itself ([#1528](amendments/local-topology/1528-trusted-java-in-checkout.md)), so the build sees everything your own build sees, `.git` included. **It runs the build tool's `clean` in your checkout** (scip-java's default build is Gradle `clean` or Maven `clean verify`), so existing build outputs are removed and rebuilt, as running scip-java yourself would; it then writes `build/`, `target/`, `.gradle/` and a configured `buildDir` there, as your build does. As with scip-java, an executable `gradlew` or `mvnw` runs the build; one that is missing `gradle/wrapper/gradle-wrapper.jar`, `gradle-wrapper.properties` or `.mvn/wrapper/maven-wrapper.properties` refuses the plan, and one that isn't executable is ignored in favour of the `gradle` or `mvn` on your `PATH`. An edit to an indexed file while it runs ends it `stale_basis` with nothing imported; an edit that is undone before the build finishes isn't noticed. Only the indexed sources and the root `pom.xml`, `build.gradle(.kts)`, `settings.gradle(.kts)` and `gradle.properties`, and module build files above Java sources, are freshness inputs. **An edit confined to anything else the build reads, such as `buildSrc`, the root `gradle/` folder, `.mvn`, the wrapper, resources or code-generator inputs, does not mark Java evidence stale or start an automatic re-run: re-run the producer** (`trellis producer plan` and `run`). A Gradle build that waits for locks your own Gradle build holds fails as `producer_failed: build_tool_busy`; two Maven builds at once can fail each other, as they would without Trellis. Generated sources outside build output directories, for example under `src/`, that the index doesn't hold fail the import as unlisted documents.

A Gradle toolchain or a configured `buildDir` in the root build file is read as text. In a Groovy `build.gradle`, any `/` in code outside comments and ordinary strings, including slashy strings and division, means neither is read: the build runs on `JAVA_HOME` or the first JDK on your `PATH`, and only `build/` and `target/` count as build output.

### TypeScript configs shared through npm

A producer run's worktree holds no `node_modules`. When the root `tsconfig.json` `extends` an npm package, such as `@sindresorhus/tsconfig`, Trellis reads that package's config from the checkout's own `node_modules` and supplies it to the run ([#799](https://github.com/SquashMerge/trellis/issues/799)). Dependencies must be installed for this; without them, the run uses Trellis's generated tsconfig in place of the repo's, so the repo's own compiler options don't apply. The plan lists the replacement under `omitted`. Types from other installed packages are still not visible to the run. See [producer provisioning](semantic-evidence/producer-provisioning.md#scip-typescript-project-config).

### Project settings a producer plan does not read

A producer plan reads each producer's settings from the project's own files ([#717](https://github.com/SquashMerge/trellis/issues/717)), but not all of them. See [Project settings](semantic-evidence/producer-provisioning.md#project-settings).

- **TypeScript workspaces.** The plan doesn't pass scip-typescript's `--yarn-workspaces` or `--pnpm-workspaces`, so a monorepo's packages are indexed only through the root project and its `references`. Structural import resolution does resolve workspace packages ([#773](https://github.com/SquashMerge/trellis/issues/773)); this limit is about the producer only.
- **Project references to other file names.** A `references` entry must name a directory holding a `tsconfig.json`, that file, or a `tsconfig.<name>.json` such as Angular's `tsconfig.app.json`. A reference to any other name refuses the plan. So does a referenced project whose `extends` names an npm package. `--ts-project generated` runs without them.
- **Entry-only projects are widened to their directory.** A project that lists entry files in `files` is indexed with every source under its own directory, not just the files its entry files import: Trellis does not compute the import closure. A file it imports from outside its directory gets no document from it, and a file under its directory that it never imports is indexed with its options. A project whose `files` it inherits through `extends` is not widened. A low share of indexed files shows as the [coverage warning](semantic-evidence/producer-provisioning.md#project-settings).
- **A file in several projects belongs to the first.** It is indexed with the options of the first project scip-typescript emits it from, depth-first in `references` order, as in scip-typescript 0.5.1 and later.
- **Multi-project checkouts have no resident deltas.** A root `tsconfig.json` with `references` is several programs; the resident server serves one, so automatic runs of such a checkout use the batch command (the run record says `resident: project references unsupported`).
- **The tsconfig override is per command.** `--ts-project` chooses the root config for `plan` and `run`; `.trellis/producers.toml` cannot name a config for automatic runs.
- **`rust-analyzer.toml`.** `rust-analyzer scip` 1.99.1 doesn't read it (probed 2026-11-10 on 1.98.1 and 2026-11-28 on 1.99.1), so the plan doesn't capture or hash it. Cargo features come from the manifests, or from `--cargo-features`.
- **The Python environment.** The plan doesn't detect or activate a `.venv`.

## Not included

- Connecting to remote machines over SSH.
- The Herdr terminal integration (running agents in panes inside Trellis).
- Design handoff.
- Drawn class edges ([#512](https://github.com/SquashMerge/trellis/issues/512)).

These are not promises for the next release.
