# Repository tools

Contributor scripts for running verification under a shared machine lease, running targeted tests, updating MCP catalog fixtures, checking semantic re-import identity, and comparing Rust caller answers against `rustc`.

| Tool | Purpose |
| --- | --- |
| `./tools/verify` | Full verification suite: the `rust`, `tests`, `semantic`, `cohorts` and `checks` lanes. `lint` and `browser` are the two halves of `rust` and can be named alone; `ratchet` runs only when named. The `checks` lane names each check as it starts, and interrupting verify prints the output captured so far from unfinished lanes. |
| `tools/heavy_run.sh`, `tools/heavy_run.py` | Shared machine lease used automatically by `./tools/verify` when `MIMIR_HEAVY_LOCK_FILE` is set. |
| `tools/test-selected` | Run only the tests mapped to specific source or test files. |
| `tools/bless-mcp-fixtures` | Regenerate the three reviewed MCP catalog and input-case fixtures. |
| `tools/semantic-identity.py` | Compare `index.db` tables row for row across two semantic-import runs. |
| `tools/rustc-check/check.py` | Compare Trellis's Rust caller answers against `rustc` on adversarial fixtures. |

## Heavy runs and the shared lease

A full `./tools/verify` uses most of a machine. When several sessions share one host (builders, review bots, containers), set `MIMIR_HEAVY_LOCK_FILE` so they take turns through a shared lease.

- **When `MIMIR_HEAVY_LOCK_FILE` is set**, `./tools/verify` acquires the lease itself (for all lanes or any `--lane` subset), runs, and releases it. Arguments, environment, and exit status stay unchanged. Do not wrap `./tools/verify` in `heavy_run.sh`.
- **When unset or empty** (CI or a personal laptop), `./tools/verify` runs directly without Python.
- **When `MIMIR_HEAVY_LOCK_HELD` is non-empty**, `./tools/verify`, `heavy_run.sh`, and `heavy_run.py` run directly without re-acquiring the lease.

### Tiers and queue rules

The main pool has `MIMIR_HEAVY_MAIN_SLOTS` slots (range `2` to `8`, default `2`). Choose a tier with `MIMIR_HEAVY_TIER`:

- **`medium` (default for `./tools/verify` and `heavy_run.sh`):** holds one main slot so two medium jobs can run at once. Use for verify, builds, and untimed tests. Caps `CARGO_BUILD_JOBS` at `MIMIR_HEAVY_MEDIUM_CARGO_JOBS` (range `1` to `256`, default `8`); a lower caller value is kept, and an explicit `-j` wins.
- **`large`:** holds every main slot and waits for running small jobs to finish so it runs alone. Use for timing measurements (for example `MIMIR_HEAVY_TIER=large ./tools/verify`).
- **`small`:** uses its own `MIMIR_HEAVY_SMALL_SLOTS` pool (default `2`) and queue so short jobs (lint or one warm test binary) do not wait on medium jobs. Runs at lower CPU priority (`nice +10`, 4 build/test threads) and stops jobs past `MIMIR_HEAVY_SMALL_MAX_S` (default `900` seconds, grace `20` seconds) with exit code `125`; rerun at `medium` if capped. While a large job holds the machine, new small jobs queue in the main queue as medium and run after it, keeping small CPU priority and thread limits without the time cap.

Waiting jobs queue FIFO so later medium jobs cannot starve a large job. A large job at the head of the queue captures main slots as they free until it holds them all. A runnable medium job can backfill a free slot past waiters that cannot use it (class-blocked mediums, waiters whose slot count cannot reach the free slot, and non-head large jobs); those waiters keep their queue positions.

Set `MIMIR_HEAVY_EXCLUSIVE_CLASS` (empty or `^[a-z0-9][a-z0-9-]{0,31}$`) so medium jobs in the same class never share main slots while other medium jobs may pass them. When a lease file or Worklink relay is configured and `MIMIR_HEAVY_LOCK_HELD` is empty, an invalid class fails every tier before running; a valid one affects medium jobs only. Exclusivity holds only when all participants run mimir `rc37` or newer (or this copy).

### Requirements and settings

- `MIMIR_HEAVY_LOCK_FILE` must point into a directory writable by every participant.
- Requires Python 3.9 or newer (`MIMIR_HEAVY_PYTHON` overrides `python3`) and `timeout` (`gtimeout` on macOS). If `MIMIR_HEAVY_LOCK_FILE` is set but the lease cannot run (including an unknown tier), `./tools/verify` fails instead of running unlocked.
- `MIMIR_HEAVY_LOCK_TIMEOUT` (default `7200` seconds) covers queue wait plus run time.
- `MIMIR_HEAVY_LABEL` (max `120` chars) adds a display label to holder and ticket records.
- `MIMIR_HEAVY_SMALL_MIN_FREE_GIB` (default `0`, off) optionally gates small-tier admission on free host memory.
- See the top of `tools/heavy_run.sh` for all remaining settings.

This lease schedules cooperating sessions on one machine. It is not a security boundary.

### Upstream provenance

`tools/heavy_run.sh` and `tools/heavy_run.py` are copied from `scripts/heavy_run.sh` and `scripts/heavy_run.py` in the public `SquashMerge/mimir` repository at commit `132fa304d` (tag `v1.0.0rc38`). Do not diverge from the shared protocol here: change it in `mimir`, copy both files over, and keep Trellis's single edit in `heavy_run.py` (an early direct-run return in `run()` when `MIMIR_HEAVY_LOCK_HELD` is non-empty). `heavy_run.sh` is unmodified (its usage text still says `scripts/heavy_run.sh`).

Upstream `mimir` file SHA-256 digests:

```text
fdec13abb4828b0f72b4865fb0782a867c602a17a2a85e2ab5f50aac996a979d  heavy_run.sh
7d6cbb09dbba29184344002c57635227cc1de203222e05fb8c88a9b2a14e911f  heavy_run.py
```

`tools/verify-heavy-lease-test.py` (in the `checks` lane) verifies how `./tools/verify` integrates with the lease.

## Running selected tests

Run only the tests for the files you changed:

```sh
tools/test-selected src/foo.rs tests/core/bar.rs::my_test
```

Every argument is a repo-relative file path or `path::test_name` (there are no options). Set `TRELLIS_TEST_SELECTED_PRINT=1` to print the mapped commands without running them.

### Selector mapping

| Selector | Command (run from the repository root) |
| --- | --- |
| `src/**.rs` in the library | `cargo nextest run … --lib -E 'test(/^<module>::/)'` |
| `src/**.rs` only in a binary (`src/main.rs`, `src/bin/<name>.rs`, and their modules) | `cargo nextest run … --bin <name>`, with the same module filter |
| `tests/<name>.rs`, `tests/<name>/main.rs` | `cargo nextest run … --test <name>` |
| Other file under `tests/<name>/` | `cargo nextest run … --test <name> -E 'test(/^<module>::/)'` |
| Any Rust row with `::test_name` | Same target with `-E 'test(/^<module>::(.+::)?<test_name>$/)'` |
| `tests/*.test.cjs`, `tests/*.test.mjs`, `tools/semantic-contract/test/*.test.mjs`, `tools/synthetic-cohorts/test/*.test.mjs` | `node --test <reporters> <file>` |
| `herdr-mod/test/*.test.mjs` | `node --import ./herdr-mod/test/register.mjs --test <reporters> <file>` |
| Any Node row with `::test name` | Adds `--test-name-pattern=^<test name, escaped>$` |
| `tools/*-test.py`, `tools/**/test_*.py` | `python3 <file>` |
| Any Python row with `::test_method` or `::Class.test_method` | Adds `-k '*.<name>'` |

In the Rust rows, `…` is `--locked --features test-support --no-fail-fast --no-tests=fail`, with `CARGO_TARGET_DIR` set to `target-test-support` (or `$CARGO_TARGET_DIR-test-support`) under the `rust-toolchain.toml` toolchain. Requires Python 3.9+ and `cargo-nextest` `0.9.150` or newer (missing or older nextest exits `127`).

### Behavior and exit codes

- **All selectors map before anything runs.** Any unmappable selector prints an error, runs nothing, and exits `2`.
- **Each mapped command must run at least one unskipped test.** Nextest exits `4` when nothing matches; Node and Python runs are checked via their test output and fail (nonzero exit) if zero unskipped tests ran. A Python test file is run as the file itself, so it must end in `unittest.main()` under `if __name__ == "__main__":`.
- **Module resolution:** For Rust, `<module>` follows `mod` declarations (including `#[path = "..."]`) from the crate root. Selecting a file runs its module and submodules; selecting a crate root runs the whole target. Tests that live in a separate integration file must be selected directly.
- **Deduplication and exit status:** Identical commands run once. Each command is printed before running; a failure does not skip later commands, and the script exits with the first failure's status.

### Refused selectors (exit 2)

- Selectors starting with `-`, absolute paths, missing paths, directories, or paths resolving outside the checkout (including symlinks).
- `tests/browser/**` (owned by `./tools/verify --lane browser`).
- `tests/mcp-catalog-sdk.test.mjs` and `tests/mcp-smoke.test.mjs` when `tests/mcp` packages are not installed (`./tools/verify` installs them).
- `tools/selection/**` and `tools/extraction/**` (standalone research harnesses not run by verify).
- `tests/fixtures/**` and `tests/proptest-regressions/**` (test data).
- Rust files unreachable from any library, binary, or test target, or helpers shared across test binaries (`tests/support/*.rs`, `tests/common/*.rs`).
- Rust targets with unreadable module trees: module cycles, more than `20000` modules, source files over `16 MiB` or non-UTF-8, or `#[path]` attributes other than plain or raw string literals (excluding `cfg_attr`, byte strings, or escapes other than `\\`, `\"`, `\'`). A library file still maps if a different target is unreadable.
- Invalid test names: non-identifier Rust paths, Node names not matching a whole string literal in the file, or Python names not matching `test_method` / `Class.test_method` defined directly in the file (dynamic or inherited names are refused).
- Unmapped paths such as `web/*.js`, `examples/`, `build/`, and documentation files.

## MCP catalog fixtures

Do not hand-edit generated MCP fixtures or patch code to dump them. After a catalog change, or to resolve a merge conflict in a fixture (take either side first), run:

```sh
tools/bless-mcp-fixtures
```

This runs two tests with `TRELLIS_BLESS_MCP_CATALOG=1` (`mcp::catalog::tests::exact_full_catalog_and_bounds` and `mcp::input_envelope_tests::every_dropped_bound_is_still_enforced`), rewrites the three generated fixtures in canonical sorted JSON with a trailing newline, and still enforces tool names and frame bounds:

- `tests/fixtures/mcp/default-catalog.json` — the catalog `trellis mcp` lists, with small output envelopes and bound-free input schemas
- `tests/fixtures/mcp/default-catalog-full.json` — the same tools with `--full-output-schemas`
- `tests/fixtures/mcp/input-cases.json` — generated valid and bound-breaking input cases and answers

Review the diff and commit it. `tests/fixtures/mcp/protocol.json` is hand-maintained (it holds request inputs and placeholder responses such as `toolVersion`) and is not rewritten by `bless-mcp-fixtures`.

## Re-import identity harness

`tools/semantic-identity.py` checks whether a change to semantic import publishes identical evidence. Each binary runs in its own private `HOME` and daemon, indexes the same checkout, imports the same saved SCIP artifacts via `trellis producer pickup`, and compares every table of the two `index.db` files row for row after normalizing random IDs and wall-clock times.

```sh
python3 tools/semantic-identity.py --workspace <checkout> \
  --artifact rust-analyzer=<saved.scip> --artifact scip-typescript=<saved.scip> \
  --binary base=<trellis from main> --binary head=<trellis from the change> \
  --scratch <new dir>
```

Run it through the heavy-run lease at the `medium` tier because it performs real imports.

- **Inputs and options:** `--scratch` must not already exist. The scratch directory with `report.json` always stays. Pass `--keep` to keep each run's private `HOME` and index too, `--json <path>` to write an extra copy of `<scratch>/report.json`, and `--env <label>=<KEY>=<VALUE>` to toggle a measurement-only switch (keys must match `^TRELLIS_[0-9]+_[A-Z0-9_]+$`).
- **Worktree rewriting:** An artifact saved from `trellis producer run` names the run's private worktree as its project root; the harness imports a copy naming `--workspace` instead and changes nothing else.
- **Control run first:** Pass the same binary twice first. It must report `identical` to prove normalization is complete for that workspace and those artifacts.
- **Strict vs. `--cross-binary`:** Two distinct Trellis binaries never match strictly because the native index embeds the executable's digest in revision, proof, and provenance IDs. For a strict check, build one binary with a `TRELLIS_<issue>_<NAME>` switch and compare it against itself with `--env`. Use `--cross-binary` as a second check: it masks binary-identity fields (executable digest/path, toolchain hash, native revision ID, derived proof/provenance IDs, and payload join-input digests) while requiring every other column and row count to match.
- **Exit codes:** `0` when identical, `1` when different (details in `<scratch>/report.json`), `2` on invalid arguments or run failure.

## `rustc-check`

`tools/rustc-check/check.py` compares Trellis's Rust caller answers with the calls `rustc` compiled on two adversarial fixtures. It qualifies the resident `rust-analyzer` driver; `./tools/verify` runs only its unit tests, while the `rustc check` workflow runs the full check when the driver, its pin, or the check changes. See [tools/rustc-check/README.md](rustc-check/README.md).
