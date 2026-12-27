# Release builds

Release targets are ARM64 macOS (`aarch64-apple-darwin`, Metal enabled, deployment target `14.0`) and Linux GNU on x86-64 (`x86_64-unknown-linux-gnu`) and ARM64 (`aarch64-unknown-linux-gnu`), both CPU-only on a glibc `2.31` baseline. Intel macOS, musl, code signing, notarization, and bundled model weights are not included.

`tools/release/release.py build --target <target>` selects `--features metal` on macOS and CPU-only on Linux. `Cargo.toml` defaults and ordinary `cargo build` / `cargo build --release` stay CPU-only. Runtime backend selection is unchanged: `auto` may fall back to CPU, while `TRELLIS_SEARCH_BACKEND=metal` never falls back silently.

## What to do on release day

Follow every step below in order. Any blocking condition stops the release until resolved. See release checklist [#529](https://github.com/SquashMerge/trellis/issues/529).

1. **Check the parity reference corpus (every release — blocking).**
   From the checkout root, verify that the reference corpus on the release machine matches [`reference-corpus.json`](semantic-search-eval/reference-corpus.json) (see [semantic-search-eval/README.md](semantic-search-eval/README.md#parity-reference-corpus)):

   ```sh
   <root>/venv/bin/python tools/semantic-search/check-parity.py --verify-reference \
     --evidence-root <root> --model-pin-manifest <root>/verified-download-manifest.json
   ```

   A missing or modified corpus blocks the release until it is restored or rebuilt (`python3 tools/semantic-search/rebuild-reference.py --root <root>`), so that the next model, Candle, or embedding change can still be checked.

2. **Re-run full CPU and Metal parity only if model, Candle, or embedding code changed (change-triggered — blocking when triggered).**
   There is no per-release parity gate. When the model, Candle version, or embedding code changed since the last release, run the full form-`c` CPU and Metal check across all `6,722` cards and `50` queries in [semantic-search-candle.md](semantic-search-candle.md). The seven-row fixture, a missing model/corpus, or CPU fallback cannot satisfy this gate; explicit Metal parity runs must fail if Metal is unavailable.

3. **Verify candidate builds pass on all three targets (blocking).**
   Run `release-candidates.yml` (by manual dispatch, or by a PR that touches its release paths) and confirm all three native rows and every `suite` job pass:
   - Native test suite on each target. It runs beside the build: `tests` and `checks` together run every default lane of `./tools/verify`, and macOS also has `metal` (clippy and the tests with the Metal feature).
   - Archived-binary indexing, status, and browser smoke on the exact packaged bytes.
   - Linux ELF architecture, interpreter, dynamic dependency, and imported GLIBC `<= 2.31` audit, plus clean glibc `2.31` userspace execution smoke.
   - Every archive packages `trellis`, `LICENSE`, `THIRD-PARTY-NOTICES`, and the target's pinned resident drivers (`trellis-rust-analyzer-driver`, `trellis-pyrefly-driver`).

4. **Run the installed-binary MCP dogfood check (blocking).**
   Stop any existing daemon first, clean-install the candidate archive, index and import Rust and JavaScript semantic evidence, configure the optional search model, wait for background embedding to finish, and run `./tools/mcp-smoke` (details under [Installed-binary MCP dogfood](#installed-binary-mcp-dogfood)). Any nonzero exit blocks publication: finish the setup or fix the cause and rerun, and never mark a failed or partial run as qualified. Retain `mcp-smoke.json` with the archive checksum and tested checkout SHA.

5. **Complete the manual dogfood checks (blocking).**
   Complete the [#150 eight-task MCP run](https://github.com/SquashMerge/trellis/issues/150) with no fallbacks and responses under the agent size limit, plus the Claude Desktop UI review with no new P1 gaps. `./tools/mcp-smoke` does not replace either check.

6. **Tag and publish (blocking rules).**
   Push a tag named `v<Cargo package version>` matching `Cargo.toml` exactly to `SquashMerge/trellis`:
   - Only a pushed `v<Cargo package version>` tag can publish to GitHub Releases; manual and PR runs remain CI candidates (see [owner ruling](https://github.com/SquashMerge/trellis/issues/338#issuecomment-6415629491)).
   - Publication waits for all three target rows and every `suite` job; a failed, cancelled, or skipped job blocks it. It then validates all three targets' archives, checksums, and provenance from that run, creates a draft release, uploads all `9` required assets (`3` per target: `.tar.gz`, `.tar.gz.sha256`, `.tar.gz.provenance.json`), and only then publishes the release.
   - If a job got no hosted runner (GitHub has cancelled such jobs after about 15 minutes) or lost its runner, use "Re-run failed jobs" on the same tag run. Jobs that passed keep their results.
   - A Cargo prerelease version (for example `0.1.0-rc.1`) publishes as a GitHub prerelease.
   - **Never overwrite or delete a public release.** An existing release or draft causes publication to fail. If publication fails partway, inspect the unpublished draft, delete that draft explicitly, and rerun.
   - Verify the live GitHub Release and its `9` assets directly after the tagged workflow finishes.

## Build and inspect candidates locally

### Linux candidate (glibc 2.31 baseline)

Build on a native Linux runner of the target architecture using the pinned Ubuntu `20.04` (glibc `2.31`) image, which installs the Rust toolchain from `rust-toolchain.toml` (not a host glibc SDK):

```sh
docker build -f tools/release-linux.Dockerfile -t trellis-release-glibc231 .
docker run --rm -v "$PWD:/work" trellis-release-glibc231 \
  python3 tools/release/release.py build --target aarch64-unknown-linux-gnu
```

Use `x86_64-unknown-linux-gnu` on an x86-64 runner. CI sets `TRELLIS_BUILD_COMMIT` to the tagged commit (ordinary builds use `dev`; Git commits and branch switches do not refresh build identity). Never enable `test-support` in a shipping binary.

Run the native suite on each supported platform. The browser suite can run on a current native host, which is separate from running the archived binary inside clean glibc `2.31` userspace. After building, inspect ELF architecture, interpreter, dynamic dependencies, and imported GLIBC versions, then run the exact archived binary inside clean glibc `2.31` userspace. Imported GLIBC versions alone do not prove execution compatibility, and build-image provenance does not establish a Linux kernel baseline.

### macOS candidate (ARM64 + Metal)

Build on an ARM64 Mac with the pinned toolchain:

```sh
MACOSX_DEPLOYMENT_TARGET=14.0 python3 tools/release/release.py build \
  --target aarch64-apple-darwin
```

Run Metal feature tests on the native Mac (hosted macOS runners do not guarantee a Metal device or separate macOS `14` execution testing; a compiled `metal` feature does not prove Metal was selected at runtime).

Unsigned browser downloads on macOS may be quarantined. After verifying the published SHA-256 checksum, remove quarantine from all three executables before installing them (`curl`, `gh release download`, and source builds are not normally quarantined):

```sh
xattr -d com.apple.quarantine trellis trellis-*-driver
```

### License notices

`THIRD-PARTY-NOTICES` in each package lists the software inside the three executables, with its license texts. The `notices` job of `release-candidates.yml` generates it once for all packages. It isn't checked in:

```sh
python3 tools/resident-ra/build.py prepare
python3 tools/resident-pyrefly/build.py prepare
python3 tools/notices.py generate --output /tmp/THIRD-PARTY-NOTICES trellis rust-analyzer pyrefly
```

- **What finds the licenses:** a pinned [`cargo-about`](https://github.com/EmbarkStudios/cargo-about), plus `tools/notices/<executable>.toml` for what it can't find: missing texts, and C code and license files inside a package.
- **What is accepted:** the list in `tools/notices/about.toml`. Adding a license is an owner decision.
- **What checks it:** the `checks` lane runs `python3 tools/notices.py check trellis`, and the two driver workflows check the drivers. The message names the package and says what to do. A new version passes if its licenses and license files are the same and its C code is in the folders that `tools/notices/` lists.
- **Network:** the first run downloads `cargo-about` into `~/.cache/trellis/`, and Cargo downloads the packages it doesn't have, including those for other platforms. After that, the check works offline until `Cargo.lock` or the `cargo-about` version changes.
- **Intel Macs:** there is no pinned `cargo-about` for them, so the check fails there.
- **Drivers:** a new driver release (`ra-driver-*`, `pyrefly-driver-*`) publishes its own `THIRD-PARTY-NOTICES`. For the packages, `python3 tools/notices.py pinned rust-analyzer pyrefly` checks that a driver's sources, its `build.py` and the Rust toolchain are those of the pinned driver release. If one changed, publish a new driver release and update the pin first. A driver tag comes from the sources alone, so after a change of only `build.py` or the toolchain, raise the version in the driver's `Cargo.toml` to get a new one.

### Provenance and release assets

Release archives, SHA-256 checksums, and provenance live on GitHub Releases. Provenance records the tagged commit, target, compiled features, toolchain, locked inputs, and archived bytes. Rebuildable source is not a claim of bit-for-bit binary reproducibility, and the workflow never bundles or downloads model weights.

## Installed-binary MCP dogfood

The packaged-byte smoke in CI is not a real-repository MCP dogfood run. Before publication:

1. Stop any running daemon from an older build (see [quickstart stopping steps](quickstart.md#2-start-trellis-and-connect-the-web-app)); `./tools/mcp-smoke` never stops a daemon, leaves an auto-started daemon running, and cannot attest which binary the daemon is running.
2. Clean-install the candidate archive (see [quickstart install](quickstart.md#1-install)).
3. Index the Trellis checkout with the candidate binary, import Rust and JavaScript semantic evidence (see [producer steps](quickstart.md#5-add-semantic-evidence)), configure the optional search model, and wait until background embedding finishes.
4. From the Trellis tooling checkout (requires Node `22+`), install pinned MCP SDK and Ajv dependencies and run `./tools/mcp-smoke` (`--query` defaults to `main` and must match a callable in the checkout):

```sh
npm ci --prefix tests/mcp --ignore-scripts
./tools/mcp-smoke --binary /absolute/path/to/installed/trellis \
  --workspace /absolute/path/to/trellis-checkout --query main > mcp-smoke.json
```

### What `./tools/mcp-smoke` checks and what blocks qualification

- `--binary` and `--workspace` are required absolute paths; the runner never builds, installs, or substitutes a Cargo binary.
- It launches `<binary> mcp --workspace <workspace> --full-output-schemas` with your normal environment, validates inputs and every returned `structuredContent` against its live closed JSON Schema, prefers a matching callable from a language with a selected semantic producer, explores it, its file and the workspace, follows a real rule row's `nextCall`, exercises every advertised tool (missing recipes, symbols, or rules instances fail rather than skip; rules pagination stops after finding an instance), and records per-call timings, sizes, and host 1/5/15-minute load averages.
- It waits up to 60 minutes for a finished index with all its search vectors and says on stderr what it is waiting for. It stops early after three polls in a row that find the vectors not loaded, or missing with no job running. The report's `wait` has how long it waited and every reason it met; each row names its `step`.
- Run it on a quiet machine. Calls keep Trellis's normal 5 s deadline, and a rules answer on the Trellis checkout takes about 2 s of CPU, so builds running beside it can fail the smoke with `deadline_exceeded`.
- The JSON report stores only closed labels, codes, counts, sizes, and timings—never tokens, source text, raw tool responses, or subprocess stderr.
- **Blocking failures (exit code `1`; usage/missing deps exit `2`):** any tool error (including `deadline_exceeded`), schema mismatch, missing or stale evidence for a selected semantic producer, unavailable or incomplete search index (`search_coverage_building` if embedding is still running after that wait, `missing_search_capability` when search has no usable model; a lexical answer without the model fails), unready workspace, or missing capability.
- **Non-blocking observations:** languages with no selected producer report `not_configured` (not failed, though that does not qualify semantic support for them); watcher degradation reports separately; native partial coverage, rule deviations, and `unknown` conformance are not tool errors. This is a smoke check, not exhaustive graph or source verification.

## Stress lane

`.github/workflows/stress.yml` runs the Rust tests under CPU load multiple times on `ubuntu-latest` and `macos-latest` to catch flaky tests (timing assumptions, missing settled waits, unbounded waits) before release PRs. It never gates a PR (no `pull_request` trigger; not a required check). It runs weekly (Sunday `06:23` UTC) and on manual dispatch (`timeout-minutes: 350`).

### Dispatch on GitHub Actions

```sh
gh workflow run stress.yml -f repeat=3 -f load=2 -f os=both
```

Optional inputs (and defaults): `repeat` (`3`; `0` runs only the deep property pass), `load` (`2` busy loops per core), `os` (`both`, `ubuntu-latest`, or `macos-latest`), `test_threads` (empty), `filter` (empty, nextest filter expression such as `binary_id(trellis::http)`), and `proptest_cases` (`1024`; `0` skips the deep pass).

Each runner runs `cargo nextest run --profile stress --no-fail-fast` `repeat` times under `yes > /dev/null` load (Ubuntu restores `rust.yml`'s `tests` cache). After the repetitions, it runs the curated property tests ([tests/property-testing.md](../tests/property-testing.md)) once without load under the `deep` nextest profile (`PROPTEST_RNG_SEED` = run ID). The job summary lists each failed test and the repetitions it failed in. Failures upload `stress-<os>-attempt-<n>` and `proptest-deep-<os>-attempt-<n>` artifacts (14-day retention) with logs, JUnit XML, seeds, and regression files. Nothing files issues automatically; a human or supervisor triages failures as defects (see the concurrency rules in [CLAUDE.md](../CLAUDE.md)).

In December 2026, a default run took about 3½ to 5 hours per runner in most cases: 2½ to 4 hours for the build and the repetitions, then about an hour for the deep pass. A macOS runner with 5 cores took 1½ hours. The time varies a lot between runs ([#1930](https://github.com/SquashMerge/trellis/issues/1930)). On an 18-core M-series Mac, the deep pass takes about 22 minutes at `1024` cases.

### Run locally

Run under the shared heavy-run lease or lock (`tools/stress` defaults locally to `--repeat 3 --load 2 --proptest-cases 0`):

```sh
/usr/bin/lockf -k /tmp/trellis-factory-verify.lock \
  ./tools/stress --repeat 2 --load 2 -- -E 'test(/watcher/)'
```

To run only the deep property pass locally:

```sh
/usr/bin/lockf -k /tmp/trellis-factory-verify.lock \
  ./tools/stress --repeat 0 --proptest-cases 1024
```

Local output goes to `target-test-support/stress/` (`rep-<n>.log`, `rep-<n>-junit.xml`, `summary.md`, plus `deep/deep.log`, `deep/junit.xml`, `deep/seed.txt`, and on failure `deep/regressions/`). In CI, `stress.yml` passes `--out target-test-support/stress-deep` for the deep pass.
