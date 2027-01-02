# Semantic producers

Semantic producers are external language indexers that generate [SCIP](https://scip-code.org/) artifacts so Trellis can resolve call targets and references beyond syntax alone. Producers are optional and configured per language. Without a producer, Trellis still indexes declarations, syntax call sites, control regions, metrics, and structural references.

**Quick start:** run `trellis producer doctor` inside your checkout, install a pinned producer with `trellis producer install <producer>`, then run `trellis producer plan` and `trellis producer run`. For a short walkthrough, see [Quickstart: Add semantic evidence](quickstart.md#5-add-semantic-evidence).

## Pinned producers and prerequisites

Trellis accepts only these exact producer versions. It never bundles producers and never installs one unless you explicitly run `trellis producer install <producer>`.

| Language | Producer | Pinned version | Install command | Prerequisites |
| --- | --- | --- | --- | --- |
| JavaScript, TypeScript | `scip-typescript` | `0.4.0` | `npm install -g @sourcegraph/scip-typescript@0.4.0` | Node 18.14.0 or newer, except Node 19.0–19.3; `npm` |
| Python | `pyrefly` | `1.6.0-dev.2` | `trellis producer install pyrefly` | `curl`, `tar`, `gzip` (install only; binary has no runtime prerequisite) |
| Java | `scip-java` | `0.14.2` (reports `0.0.0-SNAPSHOT`) | `trellis producer install scip-java` | `curl` (install); JDK 17+ (`JAVA_HOME` or on `PATH`) to run |
| Rust | `rust-analyzer` | `1.99.1` | `rustup component add rust-analyzer --toolchain 1.99.1` | `rustup` and Rust toolchain `1.99.1` (`rustup toolchain install 1.99.1 --component rust-analyzer`) |

- `trellis producer install pyrefly` and `trellis producer install scip-java` download the pinned upstream release artifact, verify its SHA-256 hash, and install the executable into `~/.local/bin` (creating the directory if needed). Make sure `~/.local/bin` is on your `PATH`.
- `trellis producer doctor` (add `--json` for JSON) is read-only, needs no daemon, and always exits `0`. It reports each relevant producer as `ready`, `missing`, `wrongVersion`, `unverifiable`, or `prerequisiteMissing`, with the exact pinned install command when not ready.
- `trellis producer install <producer>` prints the pinned command, asks on a terminal unless you pass `--yes`, runs only that command, and re-runs `doctor`. Without a terminal and without `--yes`, it refuses with `confirmation_required`. Missing prerequisites fail with `prerequisite_missing`; Trellis never installs prerequisites.
- Version-manager shims (`mise`, `asdf`, `pyenv`) are refused as `unverifiable`. Put the real executable's `bin` directory on `PATH`, or pass the real executable path with `--executable` to both `plan` and `run`.
- For a trusted Gradle run whose root build file declares a toolchain (such as `JavaLanguageVersion.of(21)`), that JDK version must be available via `JAVA_HOME` or `PATH`.

For exact SHA-256 pins and E2E verification details, see [Producer provisioning](semantic-evidence/producer-provisioning.md).

### Use a different Node for Trellis

Put the supported Node installation's `bin` directory first on `PATH` for the command,
without changing your shell or project's default Node:

```sh
PATH="/opt/node22/bin:$PATH" trellis producer plan --producer scip-typescript
```

Use the same prefix on both `producer plan` and `producer run`. Trellis normally prefers a
`node` beside the `scip-typescript` launcher, if present. If that Node is too old, pass
`--executable /path/to/bin/scip-typescript` on both `plan` and `run` to use the first `node`
on your command's `PATH` instead. `producer run` reports the detected version when it is
unsupported.

## Running a producer

A manual producer run always has two steps: `plan` inspects inputs and prints `planSha256` without running anything; `run` repeats the plan and executes only if the hash still matches.

```sh
PLAN=$(trellis producer plan --producer scip-typescript | jq -r .planSha256)
trellis producer run --producer scip-typescript --plan-sha256 "$PLAN" | jq '{state, outcome, errorCode}'
```

Success is `"state": "done"` and `"outcome": "imported"`. Use the same commands for `pyrefly` and `scip-java`.

`rust-analyzer` requires `--trust trusted` on both commands:

```sh
PLAN=$(trellis producer plan --producer rust-analyzer --trust trusted | jq -r .planSha256)
trellis producer run --producer rust-analyzer --trust trusted --plan-sha256 "$PLAN" | jq '{state, outcome, errorCode}'
```

### Trust profiles

| Profile | Behavior |
| --- | --- |
| `--trust restricted` (default) | Runs no repository code. Omits Java build files, `lsif-java.json`, `pyproject.toml`, `pyrightconfig.json`, `pyrefly.toml`, `.pyrefly.toml`, and `mypy.ini`, and runs no Java build. Calls into third-party dependencies may stay unresolved. Refused for `rust-analyzer` (`profile_unsupported`). |
| `--trust trusted` | Allows the producer to run repository build logic, unsandboxed. Use only on code you trust. Required for `rust-analyzer` (build scripts and proc macros cannot be disabled). Trusted `pyrefly` runs no repository code, but reads `site-packages` from the `python3` on your `PATH`. |

**Where runs execute:**

- Every run except trusted `scip-java` runs in a private copy of the indexed files. Your checkout is not modified.
- **Trusted `scip-java`** runs your Gradle or Maven build directly inside your checkout (through an executable `gradlew` or `mvnw` wrapper, else `gradle` or `mvn` on `PATH`). It runs the build tool's `clean` first (Gradle `clean`, Maven `clean verify`), replacing existing build outputs and writing `build/`, `target/`, and `.gradle/` in your checkout. Gradle and Maven downloads use a Trellis-owned cache (`~/Library/Caches/Trellis/producers` on macOS, `~/.cache/trellis/producers` on Linux). Generated sources under `build/` or `target/` are excluded from the import and counted in `buildOutputOmitted`.

### Resource limits and failure diagnostics

Pass limit flags to both `plan` and `run` (they are part of `planSha256`):

- `--timeout-secs`: wall-clock limit in seconds. Range: `1` to `14400`. Default: `1800` (30 minutes).
- `--memory-mib`: sampled resident-set memory limit in MiB. Range: `64` to `65536`. Default: `8192` (8 GiB). For `rust-analyzer`, the default is half of machine RAM, clamped to `8192`–`16384` MiB.
- For `scip-typescript`, Node's `--max-old-space-size` is set to 80% of `--memory-mib`, with a floor of `4096` MiB. Raise `--memory-mib` if a run fails with `node_heap_exhausted` (`JavaScript heap out of memory`).

On failure, `producer run` prints a one-line summary, and `.failure` (also visible in `trellis producer status` under `lastRun`) includes the exit status, peak memory, and trailing output lines (`stderrLines` and `stdoutLines` — build tools such as Maven may report errors on stdout). `.diagnostics.stderrTail` and `.diagnostics.stdoutTail` hold longer tails.

Common failure codes:

- `plan_changed`: inputs, settings, or launchers changed between `plan` and `run`; run `plan` again.
- `stale_basis`: an indexed file changed during the run; nothing was imported; run again.
- `producer_config_unresolved`: a project config file could not be parsed or contradicted itself; Trellis never silently falls back to defaults.
- `producer_failed: build_tool_busy`: your own Gradle build held the project's locks during a trusted Java run.
- `producer_failed: node_heap_exhausted`: Node ran out of heap during `scip-typescript`; raise `--memory-mib`.

For the last two, `.failure.reason` holds the part after `producer_failed: `.

### Re-running after edits and external pickup

After an edit to an indexed file or project config, semantic evidence for affected languages becomes stale or possibly stale until you re-import. Repeat `plan` and `run` for each producer you use. This loop covers restricted runs; Rust, and Java that you run trusted, need `--trust trusted` on both commands:

```sh
for P in scip-typescript pyrefly scip-java; do
  PLAN=$(trellis producer plan --producer "$P" | jq -r .planSha256)
  trellis producer run --producer "$P" --plan-sha256 "$PLAN" | jq -c '{producer, state, outcome}'
done
```

To import a SCIP file built outside Trellis without letting Trellis run the producer, use `trellis producer pickup --producer <name> --artifact <path>` (re-imports automatically whenever that artifact file changes; remove with `--clear`), or `trellis semantic import --batch <file> --batch-sha256 <sha256>`.

## Automatic re-runs

Automatic producer re-runs are **off by default**. To enable them, add `[auto.<producer>]` tables to `.trellis/producers.toml` at the checkout root (maximum file size 64 KiB):

```toml
[auto.rust-analyzer]
enabled = true
quietSecs = 60          # 1 to 3600 (default 60; 2 with resident = true)
minIntervalSecs = 120   # 60 to 86400 (default 120; 5 to 86400, default 5 with resident = true)
batteryGate = true      # defer starts while on battery (default true)
loadGate = true         # defer starts when 1-minute load >= CPU count (default true)
```

Only `enabled = true` is required. Out-of-range values are never clamped: the whole file is rejected and `trellis producer status` reports `invalidConfig` with the reason.

**Approval rule:** `.trellis/producers.toml` alone starts nothing. Each producer also requires an approval written by a manual `trellis producer run` that ended `imported`. That approval records the trust profile, resource limits, executable, and environment of the manual run. To change an automatic run's memory limit or adopt a new default, run the producer manually again. If the producer or its runtime (such as Node) no longer match the approval, the checkout's index is garbage-collected, or the checkout's folder is replaced, a new manual run is needed; `trellis producer status` then usually reports `needsApproval`. Building the index again doesn't end an approval.

**Scheduling and gates:**

- A run starts only when the checkout has been quiet for `quietSecs`, no indexing is pending, no other producer is running, and at least `minIntervalSecs` have passed since the last automatic start.
- Editing a file during an automatic run cancels it and retries after the later of the next quiet period or `minIntervalSecs` from the cancelled start.
- A manual `trellis producer run` takes priority over an automatic run that has not reached import.
- An automatic run's process has a lower CPU priority (`nice` 10), so that other programs go first. A manual run keeps the normal priority. The lower priority is best effort: if the system refuses it, the run continues without it. It doesn't affect the import, memory or disk use.
- `batteryGate` and `loadGate` are checked at start time only (never interrupting an active run) and re-checked about a minute later. Unknown readings do not block a start.
- Automatic runs always derive settings from project files and do **not** keep manual overrides such as `--cargo-features`.

**Status:** `trellis producer status` reports an `autoRun` object per producer with `state` (`off`, `idle`, `scheduled`, `running`, `deferred`, `failed`, `needsApproval`, or `invalidConfig`), `reason`, `dueSince`, and `nextEarliestStart`. While scheduled or running, affected evidence reports **catching up** instead of **needs re-import**. After a failure, it shows **needs re-import** (`automatic re-run failed: <code>`) and backs off until both the checkout changes and `minIntervalSecs` pass. Storage contention (such as `rebuild_in_progress`) is not treated as a failure; the run stays `scheduled`.

## Resident servers

With `resident = true`, Trellis keeps a producer process warm between automatic runs and imports incremental delta batches after edits:

```toml
[auto.rust-analyzer]
enabled = true
resident = true
residentIdleSecs = 600  # 60 to 86400 (default 600)
```

- **Supported producers:** `rust-analyzer`, `pyrefly`, `scip-typescript`, and `scip-java`.
- **Required drivers:** `rust-analyzer` and `pyrefly` require the matching `trellis-rust-analyzer-driver` and `trellis-pyrefly-driver` executables in the same directory as `trellis`. Check them with `trellis producer doctor --json` (`present` under `rust-analyzer resident driver` and `pyrefly resident driver`).
- **Faster cadence:** with `resident = true`, the defaults become `quietSecs = 2` and `minIntervalSecs = 5` (minimum allowed `5`). After an automatic run falls back to the batch command, that producer's next automatic run waits at least 60 s without changes and 120 s since its last automatic start. Longer configured times still apply. See [#2001](amendments/local-topology/2001-times-after-batch-fallback.md).
- **Idle timeout:** the resident server holds memory while it waits. It stops after `residentIdleSecs` without use (default `600`, range `60`–`86400`). If a run cannot use the server, it falls back to the batch command and `trellis producer status` records why.
- **TypeScript multi-project checkouts:** a root `tsconfig.json` with `references` always uses the batch command.
- **Java resident mode:** requires a Gradle build and a manual run with `--trust trusted`. Maven builds and `restricted` runs use the batch command. The server keeps its own Gradle daemon beside any used by your own builds (observed at 4.5–5.8 GiB, and over 10 GiB after full recompiles, on a large project). You can exclude up to 16 Gradle tasks with `residentExcludeTasks = ["..."]` under `[auto.scip-java]`; see [Java provisioning](semantic-evidence/producer-provisioning.md#scip-java-jdk-and-build-tool).
- **Post-manual Rust follow-up:** a manual `rust-analyzer` run does not use the resident driver (which also extracts macro-generated calls). When `resident = true` is enabled for `rust-analyzer` and its driver is present, Trellis automatically runs one follow-up resident pass after a manual run, at the times described above (unless the manual run passed custom overrides such as `--cargo-features`). Rust shows **catching up** until that pass finishes. If it fails, `trellis producer status` shows `failed` with the reason, and the evidence from your manual run stays current.

## Project settings and overrides

`trellis producer plan` derives settings from your repository's project files and records each setting, its source, and file hashes in `planSha256`:

- **Rust:** enables only the Cargo features listed in `required-features` of workspace binaries, tests, benches, and examples (never all features).
- **TypeScript and JavaScript:** uses root `tsconfig.json`, else root `jsconfig.json`, else a generated config. Follows `references` from root `tsconfig.json` (such as Angular's `tsconfig.app.json` and `tsconfig.spec.json`). Widens entry-only `files` lists to all source files under that project's directory. Warns in `producer status` and `producer doctor` if a run covers under 25% of JS/TS files.
- **Python (`trusted`):** reads project name and version from `pyproject.toml` (`[project]`, else `[tool.poetry]`), else `setup.cfg` `[metadata]`. `restricted` uses `trellis-workspace` and `0`.
- **Java (`trusted`):** selects Maven (`pom.xml`), Gradle (`build.gradle`, `build.gradle.kts`, `settings.gradle`, or `gradlew`), or SCIP (`lsif-java.json`). Having more than one build system is refused; select one explicitly with `--java-build-tool`.

To override derived settings, pass the flags to **both** `plan` and `run`:

```sh
trellis producer plan --producer rust-analyzer --trust trusted --cargo-features test-support,extra
trellis producer plan --producer scip-typescript --ts-project generated
trellis producer plan --producer pyrefly --python-project-name myapp --python-project-version 1.0
trellis producer plan --producer scip-java --trust trusted --java-build-tool gradle
```

- `--cargo-features ''` enables no extra features.
- `--ts-project` accepts `tsconfig.json`, `jsconfig.json`, or `generated`.
- `--java-build-tool` accepts `maven`, `gradle`, or `scip` (`trusted` profile only).

## Upgrading Trellis

Trellis keeps the input directory of the last successful full run per producer. For a [resident server](#resident-servers), that can be older than its latest import. If an upgrade or a new index loses the evidence, Trellis tries once to import that run again, through normal validation and without running the producer. Whether that works depends on what the upgrade does to the index:

- **The upgrade creates the index again,** because the index schema changed, as from 0.2.4 to 0.3: the import is refused, and the evidence is gone until the producer has run again ([#2170](https://github.com/SquashMerge/trellis/issues/2170)). The stored run belongs to an index revision that includes the hash of the old `trellis` program, and the new index doesn't have it. A run with approved [automatic re-runs](#automatic-re-runs) starts by itself; otherwise run the producer once by hand, or import a current artifact.
- **The upgrade keeps the index:** the import can work if the index still has the revision that the run was made from, and the files, the project settings, the toolchain and the producer are unchanged.
- **The index is created again by the same `trellis` executable,** for example because it was damaged: the import can work if nothing else changed, because the new index then has the same revision.

Also:

- If the import is refused, or the stored inputs are missing, status, the web app, and MCP report **semantic evidence needs re-import** with a per-language reason. While an automatic run is scheduled or running, `trellis status` and MCP say **catching up** instead; the web app doesn't. Re-run the producer (or refresh your configured pickup file) to clear the warning.
- Languages that never had a producer remain `not_configured`.
- Retained inputs are disposable caches and may be removed by garbage collection; keep any archival artifacts outside Trellis.
- Upgrading from an older version that did not retain run inputs requires one fresh producer run per configured language.

## See also

- [Quickstart: Add semantic evidence](quickstart.md#5-add-semantic-evidence)
- [Known limitations: Evidence and producers](known-limitations.md#evidence)
- [Local topology T09: Semantic producer orchestration](local-topology.md#t09--semantic-producer-orchestration-21)
- [Producer provisioning and E2E verification](semantic-evidence/producer-provisioning.md)
