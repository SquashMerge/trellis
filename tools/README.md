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

The lease has two slots, and each job names its tier in `MIMIR_HEAVY_TIER`:

- **medium** holds one slot, so two medium jobs can run at once. Use it for
  verify, builds and tests whose timing is not being measured.
- **large** holds both slots and runs alone. Use it for measurements and anything
  that needs a quiet machine. The lease scripts treat a job that names no tier as
  large.
- **small** has its own slot and queue, so it never waits on medium or large
  jobs. It is for short, bounded jobs such as the lint lane or one focused test
  binary on a warm build. It runs at lower CPU priority with four build and test
  threads, and stops a job that runs past `MIMIR_HEAVY_SMALL_MAX_S` (default
  900 seconds) with a distinct exit code; rerun such a job at the medium tier.

Waiting jobs queue first in, first out, so later medium jobs can't starve a large
one. A large job at the head of the queue keeps the slot it gets while it waits
for the other.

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
plus the run itself. Raise it when the queue may be long. The other settings are
listed at the top of `heavy_run.sh`.

This is scheduling between cooperating sessions on one machine. It is not a
security boundary.

### Where the scripts come from

`heavy_run.sh` and `heavy_run.py` are copies of `scripts/heavy_run.sh` and
`scripts/heavy_run.py` from the public SquashMerge/mimir repository at commit
`c4e7dadcc` (the small lane, mimir #2398, with the cross-host FIFO fix of #2397). `heavy_run.sh` is unmodified.
`heavy_run.py` has one Trellis change: when `MIMIR_HEAVY_LOCK_HELD` is non-empty,
`run()` runs the command directly, as `heavy_run.sh` does. Every participant must
run the same protocol, so don't change it here: change it in mimir, copy the new
files over and keep that one change. The SHA-256 hashes of the mimir files:

```
e552d52c9ff69c68f033ab66ebd892f8f5578704763f123f26b8154fd67e731d  heavy_run.sh
af7fdb124700df6cc2989ea941add215bce69a7b4d8e39adc8c06274f585cc45  heavy_run.py
```

`heavy_run.sh` runs the `heavy_run.py` beside it, so the copies need no path
changes. Only its usage message still says `scripts/heavy_run.sh`.

`verify-heavy-lease-test.py` (in the `checks` lane) covers how verify uses them.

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

