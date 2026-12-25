# Contributing to Trellis

Before writing code or reviewing changes, read [AGENTS.md](AGENTS.md) (mirrored in [CLAUDE.md](CLAUDE.md)). It defines Trellis's threat model (`docs/local-topology.md` § T00), concurrency rules, proportional testing policy, and where ratified contracts live.

## Prerequisites

- **Rust toolchain:** pinned in [rust-toolchain.toml](rust-toolchain.toml) (`1.99.1`, with `rustfmt` and `clippy`). `rustup` installs it automatically. Do not override it with `RUSTUP_TOOLCHAIN` or `+toolchain`.
- **Native C toolchain:** required for tree-sitter grammars and bundled SQLite.
- **`cargo-nextest`:** required by `./tools/verify` and `tools/test-selected`:
  ```sh
  cargo install cargo-nextest --locked
  ```
- **Node 22+ and Python 3.9+:** required for Node tests, MCP conformance checks, and verification scripts.

## Everyday build and test commands

| Command | Use |
| --- | --- |
| `./tools/verify --lane lint` | `cargo fmt --check` and clippy, with and without `test-support` |
| `tools/test-selected <selector>...` | Run only the tests for the files you changed |
| `./tools/verify` | Full gate (CI runs each lane as its own job) |
| `cargo run --locked -- --help` | List CLI subcommands and flags |

- **Push policy:** run `./tools/verify --lane lint` and the tests for what you changed before pushing; leave the full `./tools/verify` to CI unless CI cannot run or a reviewer asks.
- **Web app edits:** `web/` assets are embedded in the `trellis` binary at build time. Rebuild after editing anything under `web/`.
- **Offline tests:** tests run offline in temporary workspaces and never use provider credentials or remote inference.
- **Metal feature:** ordinary Cargo builds are CPU-only; use `--features metal` on ARM64 macOS when testing Metal embedding acceleration.

### Running selected tests

`tools/test-selected <selector>...` maps repo-relative paths (or `path::test_name`) to the narrowest Rust, Node, or Python test command. It refuses unmappable selectors before running anything (exit 2) and fails if a mapped command runs zero tests. Set `TRELLIS_TEST_SELECTED_PRINT=1` to print commands without running them.

See [tools/README.md](tools/README.md#running-selected-tests) for the full selector mapping table, refusal rules, heavy-run lease (`MIMIR_HEAVY_LOCK_FILE`), MCP catalog fixture blessing (`tools/bless-mcp-fixtures`), and the re-import identity harness.

## Contracts and amendments

Ratified rules live in:

- [docs/local-topology.md](docs/local-topology.md)
- [docs/mcp-readonly-pilot-contract.md](docs/mcp-readonly-pilot-contract.md)
- [docs/semantic-evidence/contract-v1.md](docs/semantic-evidence/contract-v1.md) and [docs/semantic-evidence/decisions/](docs/semantic-evidence/decisions/README.md)
- [docs/rules.md](docs/rules.md) and other per-feature contracts

New amendments go in their own file under `docs/amendments/<contract>/<issue>-<slug>.md` with a one-line pointer at the rule they change. Run `python3 tools/amendments.py` (part of the `checks` lane) to verify headers, back-links, and relative links. See [docs/amendments/README.md](docs/amendments/README.md).

## Feature Factory

Repository features can be driven from GitHub Issues through Feature Factory. The tracked `.factory.json` resolves issue numbers, `#number` references, and canonical `SquashMerge/trellis` issue URLs. See [Feature Factory operations](docs/feature-factory.md) for prerequisites, invocation, gates, and issue-writing rules.

## Repository layout

- `src/`: daemon, CLI, MCP server, native extractors, SCIP importer, search embeddings, rules checker.
- `web/`: embedded browser client (plain JavaScript, CSS, local fonts, and Pele renderer).
- `skills/`: MCP skills bundled into the binary (`explore-checkout`, `impact-analysis`, `evidence-freshness`, `propose-rules`).
- `drivers/`: resident semantic producer drivers (`rust-analyzer`, `pyrefly`).
- `herdr-mod/`: Herdr app mod displaying Architecture, Sequence, and Deviations in a pane.
- `tests/`: Rust, Node, and Playwright browser tests; `tests/mcp/` holds pinned MCP conformance dependencies; `tests/fixtures/` holds synthetic fixtures.
- `tools/`: `verify`, `test-selected`, release packaging, amendment checks, and benchmarks.
- `docs/`: user guides, ratified contracts, owner decisions, [amendments](docs/amendments/README.md), design packets (`docs/design/`), and [historical research](docs/research/README.md).

See [docs/research/README.md](docs/research/README.md) before running historical tooling. Private application artifacts, local archives, and runtime state must never be committed.
