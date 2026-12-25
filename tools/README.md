# tools

## Heavy runs and the shared lease

A full `./tools/verify` uses most of a machine. Where several sessions share one
machine (builders, review bots, containers on the same host), they take turns
through a shared lease.

- **When `MIMIR_HEAVY_LOCK_FILE` is set**, `./tools/verify` takes the lease by
  itself, for all lanes or for the lanes named with `--lane`. It waits for its
  turn, runs, and releases the lease. Arguments, environment and exit status are
  unchanged. You don't wrap the command in anything.
- **When it is unset or empty** (CI, an ordinary laptop), nothing changes and
  Python is not needed.
- **When the run is already inside the lease** (an outer wrapper took it and set
  `MIMIR_HEAVY_LOCK_HELD`), verify runs directly, so nothing waits on itself.
  `heavy_run.sh` and `heavy_run.py` do the same when they are called there.

### Tiers and the queue

The main pool has two slots (`MIMIR_HEAVY_MAIN_SLOTS`, 2 to 8), and each job
names its tier in `MIMIR_HEAVY_TIER`:

- **medium** holds one slot, so two medium jobs can run at once. Use it for
  verify, builds and tests whose timing is not being measured. It caps
  `CARGO_BUILD_JOBS` at `MIMIR_HEAVY_MEDIUM_CARGO_JOBS` (default 8); a lower value
  the caller sets is kept, and an explicit `-j` still wins. The lease scripts
  treat a job that names no tier as medium.
- **large** holds every main slot, then waits for running small jobs to finish,
  so it runs alone. Use it for measurements and anything that needs a quiet
  machine.
- **small** has its own slots (`MIMIR_HEAVY_SMALL_SLOTS`, default 2) and queue,
  so it doesn't wait on medium jobs. It is for short, bounded jobs such as the
  lint lane or one focused test binary on a warm build. It runs at lower CPU
  priority with four build and test threads, and stops a job that runs past
  `MIMIR_HEAVY_SMALL_MAX_S` (default 900 seconds) with a distinct exit code;
  rerun such a job at the medium tier. While a large job holds the machine, a new
  small job queues in the main queue as medium and runs after it, keeping its
  small CPU priority and limits but not the time cap.

Waiting jobs queue first in, first out, so later medium jobs can't starve a large
one. A large job at the head of the queue captures each main slot as it frees
and keeps it while it waits for the rest; nothing passes it there. A medium job
that can run now takes a free slot past waiters that can't use it: mediums
blocked by their exclusivity class or by a slot count that can't reach the free
slot, and large jobs not yet at the head. Those waiters keep their places.

A medium job can name an exclusivity class in `MIMIR_HEAVY_EXCLUSIVE_CLASS`.
Medium jobs with the same class don't share the main slots: the later one waits,
and other medium jobs may pass it in the queue meanwhile. The value must be empty
or match `[a-z0-9][a-z0-9-]{0,31}`. When a lease file or Worklink relay is
configured and the lease isn't already held, an invalid value fails the job at
every tier before it runs. A valid class affects medium admission only; large
and small jobs don't use it. The guarantee holds only when every helper sharing
the pool understands classes (mimir rc37 or later, or this copy).

**Verify runs at the medium tier.** A caller that sets `MIMIR_HEAVY_TIER` keeps
its choice, so `MIMIR_HEAVY_TIER=large ./tools/verify` runs verify alone, for
example when the run's timing matters.

### Requirements and settings

The variable names a path in a directory that every participant can write. The
lease needs Python 3.9 or later and `timeout` (`gtimeout` on macOS).
`MIMIR_HEAVY_PYTHON` names the interpreter when `python3` isn't suitable. If the
variable is set but the lease can't be used (including an unknown tier), verify
fails instead of running without it.

`MIMIR_HEAVY_LOCK_TIMEOUT` (seconds, default 7200) covers the time spent waiting
plus the run itself. Raise it when the queue may be long. `MIMIR_HEAVY_LABEL`
adds a short display label to the job's holder and ticket records, so people
reading the queue can tell jobs apart. The other settings are listed at the top
of `heavy_run.sh`.

This is scheduling between cooperating sessions on one machine. It is not a
security boundary.

### Where the scripts come from

`heavy_run.sh` and `heavy_run.py` are copies of `scripts/heavy_run.sh` and
`scripts/heavy_run.py` from the public SquashMerge/mimir repository at commit
`132fa304d` (tag `v1.0.0rc38`). Since rc37 it adds the backfill above: a runnable
medium takes a free slot past class-blocked waiters, waiters whose slot count
can't use it and non-head large jobs, tickets record their `main_slots`, and a
large job at the head captures slots as they free (mimir #527). Before that,
rc34 to rc37 added exclusivity classes for medium jobs
(`MIMIR_HEAVY_EXCLUSIVE_CLASS`, mimir #503), an optional host-memory gate on
small-tier admission (`MIMIR_HEAVY_SMALL_MIN_FREE_GIB`, off by default, mimir
#496) and the class in the Worklink relay. `heavy_run.sh` is unmodified.
`heavy_run.py` has one Trellis change: when `MIMIR_HEAVY_LOCK_HELD` is non-empty,
`run()` runs the command directly, as `heavy_run.sh` does. Every participant must
run the same protocol, so don't change it here: change it in mimir, copy the new
files over and keep that one change. The SHA-256 hashes of the mimir files:

```
fdec13abb4828b0f72b4865fb0782a867c602a17a2a85e2ab5f50aac996a979d  heavy_run.sh
7d6cbb09dbba29184344002c57635227cc1de203222e05fb8c88a9b2a14e911f  heavy_run.py
```

`heavy_run.sh` runs the `heavy_run.py` beside it, so the copies need no path
changes. Only its usage message still says `scripts/heavy_run.sh`.

`verify-heavy-lease-test.py` (in the `checks` lane) covers how verify uses them.

## Running selected tests

`./tools/verify` is the full gate. `tools/test-selected <selector>...` runs only the tests of
the files you name. A selector is a repo-relative path to an existing file, or
`path::test_name`. Every argument is a selector (there are no options), so a tool can append
selectors it did not write. All selectors are mapped before anything runs; if one cannot be
mapped, the script names it, runs nothing and exits 2. It never runs more than was selected.

| Selector | Command (run from the repository root) |
| --- | --- |
| `src/**.rs` in the library | `cargo nextest run … --lib -E 'test(/^<module>::/)'` |
| `src/**.rs` only in a binary (`src/main.rs`, `src/bin/<name>.rs` and their modules) | `cargo nextest run … --bin <name>`, with the same module filter |
| `tests/<name>.rs`, `tests/<name>/main.rs` | `cargo nextest run … --test <name>` |
| another file of `tests/<name>/` | `cargo nextest run … --test <name> -E 'test(/^<module>::/)'` |
| any of the Rust rows with `::test_name` | the same target with `-E 'test(/^<module>::(.+::)?<test_name>$/)'` |
| `tests/*.test.cjs`, `tests/*.test.mjs`, `tools/semantic-contract/test/*.test.mjs`, `tools/synthetic-cohorts/test/*.test.mjs` | `node --test <reporters> <file>` |
| `herdr-mod/test/*.test.mjs` | `node --import ./herdr-mod/test/register.mjs --test <reporters> <file>` |
| a Node row with `::test name` | adds `--test-name-pattern=^<test name, escaped>$` |
| `tools/*-test.py`, `tools/**/test_*.py` | `python3 <file>` |
| a Python row with `::test_method` or `::Class.test_method` | adds `-k '*.<name>'` |

`…` is `--locked --features test-support --no-fail-fast --no-tests=fail`, with
`CARGO_TARGET_DIR` set to the tests lane's directory (`target-test-support`, or
`$CARGO_TARGET_DIR-test-support`), so a selected run reuses that lane's build. Cargo runs
under the toolchain pinned in `rust-toolchain.toml`.

For Rust, `<module>` is the path by which the target's `mod` declarations reach the file,
`#[path]` included, so `src/foo_tests.rs` declared as `mod tests` in `src/foo.rs` runs
`foo::tests::`. A file's selector runs the tests of its module and of the modules below it;
a crate root (`src/lib.rs`, `tests/<name>/main.rs`) runs its whole target. A test name is
matched whole, anywhere in the file's module. Tests that live elsewhere are not run: for
`src/foo.rs` tested from `tests/core/foo.rs`, select the test file.

A command that runs no selected test fails, whatever its own exit status. nextest exits 4.
`node --test` exits 0 when a name matches nothing, so each Node command also gets a second
reporter that records the tests that finished; the script fails the command unless a test
that was not skipped ran (the named one, when a name is given; a suite's name is not a
test's). unittest before Python 3.12 exits 0 after running nothing, so the script reads its
`Ran N tests` report and fails the command when every test was skipped or none ran. A
Python test file is run as the file itself, so it must end in `unittest.main()` under
`if __name__ == "__main__":`, as all of them do. (`unittest discover -p <name>` is not
used for one file: it reads the name as a pattern and also runs a file of that name in a
package below.) The script itself runs on Python 3.9 and newer.

So a selector fails in one of two ways. A selector that cannot be mapped is refused
before any command runs (exit 2). A selector that maps but whose command runs no selected
test fails the run when that command is reached, which may be after earlier selectors'
commands ran: mapping does not prove that a test exists.

Each selector is one command; identical commands run once. Each command is printed before
it runs, a failure does not stop the later ones, and the exit status is the first failure's.
`TRELLIS_TEST_SELECTED_PRINT=1` prints the commands without running them.

Refused:

- a selector that starts with `-`, an absolute path, a path that does not exist, a
  directory, and a path that resolves outside the checkout, symbolic links included;
- `tests/browser/**`: the suite needs the built binaries and the pinned Chromium, so the
  browser lane owns it (`./tools/verify --lane browser`);
- `tests/mcp-catalog-sdk.test.mjs` and `tests/mcp-smoke.test.mjs` while the `tests/mcp`
  packages are not installed (`./tools/verify` installs them);
- `tools/selection/**` and `tools/extraction/**`: standalone research harnesses with their
  own packages, which no verify lane runs;
- `tests/fixtures/**` and `tests/proptest-regressions/**`: test data, with no single test;
- a Rust file that no library, binary or test target reaches, and a helper that several
  test binaries share (`tests/support/*.rs`, `tests/common/*.rs`);
- Rust files of a target whose modules cannot be read to their end: a module cycle, more
  than 20000 modules, a source file over 16 MiB or not UTF-8, or a `path` attribute other
  than `#[path = "…"]` with a plain or raw string (one under `cfg_attr`, a byte string, an
  escape other than `\\`, `\"` and `\'`). A file the library reaches still maps when
  the unread target is another one;
- a test name that is not an identifier path (Rust) or `test_method` / `Class.test_method`
  (Python); a Node name that is not one whole string literal of the file; a Python method
  that no class of the file, or not the named class, defines. Names built at run time and
  inherited test methods are refused by this;
- every other layout, such as `web/*.js`, `examples/`, `build/` and documents.

## MCP catalog fixture

`tests/fixtures/mcp/catalog.json` is the reviewed golden of the opt-in catalog with its full
input and output schemas (`entries()` in `src/mcp/catalog.rs`, advertised by
`trellis mcp --tools all --full-output-schemas`). `tests/fixtures/mcp/catalog-envelope.json`
is the golden of the default catalog,
where each output schema is its small envelope (#1590) and each input schema leaves out its
bounds (#1682). `tests/fixtures/mcp/input-cases.json` holds the generated valid and
bound-breaking calls, with the server's answers, that the #1682 tests check. Don't edit them by hand or patch code
to print them. After a catalog change, or to settle a merge conflict in a fixture, take either
side and run:

```
tools/bless-mcp-fixtures
```

It runs only `exact_full_catalog_and_bounds`, with `TRELLIS_BLESS_MCP_CATALOG=1`. The test
rewrites both fixtures (pretty-printed, keys sorted, trailing newline) and still checks the tool
names and frame bounds. Review the diff and commit it.
`tests/fixtures/mcp/protocol.json` is hand-maintained: it holds request inputs and expected
responses with placeholders, so it isn't blessed; edit it directly (for example its
`toolVersion`).

## Re-import identity harness

`semantic-identity.py` checks that a change to the semantic import publishes the same evidence
(#1415). Each binary under test gets its own private HOME and daemon, indexes the same workspace,
and imports the same saved SCIP artifacts with `trellis producer pickup`. The harness then compares
every table of the two `index.db` files, row for row, after normalizing the random IDs and
wall-clock times that differ between any two imports.

```
python3 tools/semantic-identity.py --workspace <checkout> \
  --artifact rust-analyzer=<saved.scip> --artifact scip-typescript=<saved.scip> \
  --binary base=<trellis from main> --binary head=<trellis from the change> --scratch <new dir>
```

- An artifact saved from a `producer run` names the run's private worktree as its project root, so
  the harness imports a copy that names the workspace instead. Nothing else in it changes.
- Give the same binary twice first. That comparison must report `identical`, which shows that the
  normalization is complete for that workspace and those artifacts.
- Two different Trellis binaries never compare as identical. The native index captures the running
  executable's own digest, which is part of every native revision ID and of every proof and
  provenance ID derived from one. So the strict check compares one binary with itself: build the
  change with a measurement-only switch that restores the old code path under an environment
  variable, and set it for one run with `--env <label>=<KEY>=<VALUE>`. Only switch names of the
  form `TRELLIS_<issue>_<NAME>` are accepted, so a run can't be pointed at another HOME, data root,
  socket or daemon.
- `--cross-binary` compares two different binaries with only the binary's identity masked: its
  executable digest and path, the toolchain hash and revision ID of each native revision, the
  proof and provenance values derived from them, and each payload's join-input digest (of the
  build's join sources and limits). Every other column, and every table's row count, must still
  match. Use it as a second check beside the strict one, not instead of it.
- The exit status is 0 when identical and 1 when different. The report (`<dir>/report.json`) lists
  each differing table with sample rows from each side.
- It runs real imports, so run it through the heavy-run lease at the medium tier.


## rustc-check

`tools/rustc-check/check.py` compares Trellis's "who calls X" answers for Rust with the calls `rustc`
compiled, on two adversarial fixtures (#1789). It qualifies the resident rust-analyzer driver and is not
part of `./tools/verify`, which runs only its unit tests. The `rustc check` workflow runs it when
the driver, its pin or the check changes. See [its README](rustc-check/README.md).
