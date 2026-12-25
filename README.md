# Trellis

Trellis is a local code index, code browser, and [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) server for one developer. It indexes JavaScript, TypeScript, Rust, Java, and Python on your machine without running repository code.

It helps people and coding agents answer four questions:

- Who calls this function, and what does it call?
- Which files or packages reference this module?
- Which architecture rules apply here, and what breaks them?
- What static sequence of calls and branches does a method contain?

Every answer says what it can prove and what it cannot. Trellis shows static evidence from a pinned snapshot, never runtime traces. Read the [Quickstart](docs/quickstart.md) to get running, and [Known limitations](docs/known-limitations.md) before relying on results.

## Supported languages and boundaries

Trellis indexes these file extensions natively with tree-sitter:

- **JavaScript:** `.js`, `.mjs`, `.cjs` (`.jsx` is not indexed)
- **TypeScript:** `.ts`, `.tsx`, `.mts`, `.cts`
- **Rust:** `.rs`
- **Java:** `.java`
- **Python:** `.py`

Indexing never runs build tools, package scripts, imports, decorators, or macros, and never edits source files. Files larger than 2 MiB (configurable up to 16 MiB via `--max-file-bytes`) are skipped with a diagnostic.

Trellis runs locally for one OS user on Unix platforms (ARM64 macOS 14+ with Metal; x86-64 and ARM64 Linux with glibc 2.31+, CPU-only). It is not a remote or multi-user server, an editor, or a debugger.

## Start here

### Option 1: Install a release binary

Download the archive for your platform from GitHub Releases and verify its SHA-256 checksum. See [Quickstart: Install](docs/quickstart.md#1-install) for exact commands.

### Option 2: Build from source

Source builds require Rust/Cargo and a native C toolchain (for tree-sitter and bundled SQLite). `rust-toolchain.toml` pins Rust `1.99.1`, which `rustup` installs automatically.

Ordinary Cargo builds are CPU-only. On ARM64 macOS, enable Metal acceleration for local semantic search with `--features metal`:

```sh
cargo install --path . --locked                   # CPU-only
cargo install --path . --locked --features metal  # macOS ARM64 with Metal
```

### Run the web app and connect an agent

1. **Open the web app** from inside your repository (requires an explicit private `--token-file` outside the checkout):

   ```sh
   mkdir -m 700 -p "$HOME/.trellis-private"
   trellis serve --token-file "$HOME/.trellis-private/token"
   ```

   Open `http://127.0.0.1:8877/` and load or paste the token file. Stopping `serve` with Ctrl-C leaves the background daemon running; run `trellis daemon stop` to stop it. See [Daemon, web server, and storage operations](docs/daemon-operations.md).

2. **Connect a coding agent** with one command (previews changes and asks first):

   ```sh
   trellis install --agents claude,codex
   ```

   Supported clients: `claude`, `codex`, `cursor`, `copilot`, and `opencode`. For manual setup (including Claude Desktop and Antigravity), see [Set up coding agents](docs/agent-install.md).

3. **Add semantic evidence (optional).** Out of the box, Trellis extracts **syntax evidence** (declarations, call sites, control regions, and structural references). Calls stay unresolved because Trellis never guesses targets. To resolve call targets with compiler-grade [SCIP](https://scip-code.org/) indexers (*producers*), run:

   ```sh
   trellis producer doctor
   ```

   See [Quickstart: Add semantic evidence](docs/quickstart.md#5-add-semantic-evidence) and [Semantic producers](docs/producers.md).

4. **Enable local semantic search (optional).** `trellis_search` works lexically out of the box. To add local vector similarity with `voyageai/voyage-4-nano`, install the verified weights explicitly (nothing downloads automatically):

   ```sh
   trellis model install
   ```

   Configuration is captured at daemon startup; restart the daemon (`trellis daemon stop`) after installing. See [Local semantic-search model and vector cache](docs/semantic-search-local-cache.md).

## Coding agents and MCP (Trellis 0.3)

`trellis mcp --workspace /absolute/path/to/repo` serves a local, read-only stdio MCP server. It needs no browser token, starts the per-user daemon if needed, and exits when the client exits.

### The three MCP tools

Trellis 0.3 exposes three MCP tools (design in [docs/design/1744-explore-first-surface.md](docs/design/1744-explore-first-surface.md)):

| Tool | Purpose | Key inputs and defaults |
| --- | --- | --- |
| `trellis_explore` | Inspect one entity: `workspace`, `symbol`, `file`, `directory`, `endpoint`, `layer`, `app`, or `rule`. | `target` (literal), optional `kind`, `aspects` (`declaration`, `callers`, `callees`, `references`, `rules`, `endpoints`, `source`, `metrics`, `structure`), `paths` (globs), `limit` (1–50), `offset` (single aspect), `detail` (compact default; `"full"` for IDs, byte ranges, proofs, provenance, coverage, bindings), `expectedBasis`. |
| `trellis_search` | Find declarations by name, meaning, or both, returning Explore-ready targets. | `query` (1–1024 UTF-8 bytes; 1–256 for `name`), `match` (`"auto"` default: exact name then meaning; `"name"` literal substring; `"meaning"` lexical + optional local embeddings), `role` (`"any"` default, `"production"`, `"test"`; invalid with `name`), `app`, `limit` (1–50, default 10), `expectedBasis`. |
| `trellis_show` | Show a symbol or file in an open Trellis browser viewer. Changes only what the viewer displays. | `target`, optional `kind` (`"symbol"` or `"file"`), `view` (`"sequence"` default for symbols, `"class"`, or `"source"` for files), `line`, `expectedBasis`. |

Start on any checkout with `trellis_explore {target: ".", kind: "workspace"}`. On a cold checkout with no index yet, that call activates the checkout and starts background indexing, returning retryable `index_not_ready` with `indexState` and `progress` until the first snapshot publishes. Other evidence calls on an unindexed checkout return `index_not_ready` without activating it.

**Additional MCP capabilities and flags:**

- **Prompts and skills:** the server provides the `trellis_propose_rules` prompt (drafts `.trellis/rules.toml` diffs for human review) and four bundled MCP skills (`trellis:explore-checkout`, `trellis:impact-analysis`, `trellis:evidence-freshness`, `trellis:propose-rules`).
- **Compact by default:** in compact `trellis_explore` responses, an omitted field either inherits its section's `meta.defaults` value or has nothing to report. Pass `detail: "full"` for full IDs, byte ranges, proofs, and provenance.
- **Schema and text flags:** by default, tools advertise small output envelopes and unbound input schemas to save model context while still validating every call in full. Pass `--full-output-schemas` to advertise full schemas. Pass `--text-results` for clients that read only `content[0].text` (such as Antigravity); compact Explore pages then stay under 10 KB. The two flags cannot be combined.

**What MCP answers do and do not prove:**

- Every answer is pinned to one published snapshot (`evidenceBasis: {indexGeneration, indexRevision}`). Pass it back as `expectedBasis` to stay on the same snapshot; restart on `revision_conflict`.
- `catchingUp: true` means recent edits may not yet appear in the snapshot.
- `partial: true` or `completeness.status: "partial"` means something may be missing; it is never proof of absence.
- Even `completeness.status: "complete"` accounts only for calls Trellis can see by name. It does not prove a function is unused: `completeness.limits` lists what is excluded (aliases, function values, re-exports, dynamic dispatch, implicit calls, procedural macros). See [What `complete` leaves out](docs/known-limitations.md#what-complete-leaves-out).
- On imported SCIP data, call bindings are classified as `direct`, `constructor`, `dynamic`, or `unknown` from measured syntax and declared targets ([Dispatch rules](docs/semantic-evidence/contract-v1.md#dispatch)). Static resolution does not prove runtime execution or dynamic dispatch.
- Use Trellis for navigation and evidence, and your own file reader to inspect returned paths and 1-based line ranges.

## Web app and CLI

### Web app

The embedded loopback browser app (plain JavaScript, CSS, and local Pele SVG rendering — no CDN) has two sections plus an evidence **Inspector**:

- **Diagrams:** **Architecture** (layers and rule deviations), **Treemap** (files sized by physical lines, colored by complexity or role), **Sequence** (source-linked static possible paths with reversible fluent Rust chain grouping), **Classes** (declarations, fields, and methods), and **Deviations** (production rule violations).
- **Files:** pinned indexed file tree, read-only cached source view, symbol outline, and live uncommitted Git diff (labelled as not indexed).
- **Libraries:** automatic local Rust/Cargo library declaration catalog, opened in context from Architecture or the Inspector (**Open in library**).

### CLI

The CLI remains available for scripting, CI, and operations. Run `trellis --help` for all commands:

- **Index and query:** `trellis index`, `trellis status [--coverage-documents]`, `trellis symbols`, `trellis query`, `trellis references`, `trellis metrics`.
- **Architecture rules:** `trellis rules check [--format compact]`, `trellis rules diff`, `trellis rules for`.
- **Semantic producers and models:** `trellis producer doctor|install|plan|run|cancel|status|pickup`, `trellis semantic import`, `trellis model install|list|remove`.
- **Agents, hooks, and integrations:** `trellis mcp`, `trellis install`, `trellis uninstall`, `trellis doctor`, `trellis events pending`, `trellis hook grade`, `trellis api` (used by the [Herdr mod](herdr-mod/README.md)).
- **Daemon and storage:** `trellis serve`, `trellis daemon`, `trellis daemon stop`, `trellis gc --report|--run`.

A CLI read (`status`, `symbols`, `query`, `references`, `rules check`, `metrics`) on a cold checkout starts indexing automatically and waits up to 90 seconds (printing progress every 10 seconds to stderr).

## Storage and daemon

One per-user daemon is the sole writer for every checkout's index and request queue. Indexes are per checkout (each Git worktree gets its own), disposable, and stored in per-user cache/data directories **outside the repository** (`--state-dir` is removed). Publication is atomic: a failed or cancelled run leaves the previous validated snapshot readable.

The daemon collects eligible derived indexes automatically at most hourly. Inspect or trigger cleanup manually with `trellis gc --report` (read-only) and `trellis gc --run`. See [Daemon, web server, and storage operations](docs/daemon-operations.md) and [Local topology](docs/local-topology.md).

## Development

```sh
./tools/verify --lane lint          # cargo fmt and clippy, with and without test-support
tools/test-selected <selector>...   # run only tests for changed files
./tools/verify                      # full gate (requires cargo-nextest)
cargo run --locked -- --help
```

`./tools/verify` requires `cargo-nextest` (`cargo install cargo-nextest --locked`). The web app is embedded in the binary; rebuild after editing `web/`. Tests are offline and use temporary workspaces.

### Running selected tests

`tools/test-selected <selector>...` maps repo-relative file paths (or `path::test_name`) to the narrowest Rust, Node, or Python test command and fails if a selector cannot be mapped (exit 2) or runs zero tests. Set `TRELLIS_TEST_SELECTED_PRINT=1` to print commands without running them. See [tools/README.md](tools/README.md#running-selected-tests) for the complete selector table and refusal rules.

### Feature Factory

Repository features can be driven from GitHub Issues through Feature Factory. See [Feature Factory operations](docs/feature-factory.md).

### Repository layout

- `src/`, `web/`: daemon, CLI, MCP server, and embedded browser app.
- `skills/`: MCP skills bundled into the binary.
- `drivers/`: resident semantic producer drivers (`rust-analyzer`, `pyrefly`).
- `herdr-mod/`: Herdr app mod that displays Architecture, Sequence, and Deviations in a pane.
- `tests/`: Rust, Node, and Playwright browser tests (`tests/fixtures/` holds synthetic fixtures).
- `tools/`: `verify`, `test-selected`, release, and check scripts.
- `docs/`: user guides, contracts, owner decisions, [amendments](docs/amendments/README.md), design packets (`docs/design/`), and [historical research](docs/research/README.md).

## License

Trellis is source-available under the [Business Source License 1.1](LICENSE) (`BUSL-1.1`).

Production use is free if you are an individual, use Trellis non-commercially or for education or research, or are an organization (with affiliates) of at most 5 employees and contractors, under US$5M annual revenue, and under US$50M total outside funding. Non-production use (reading, modifying, testing) is always free, and anyone may evaluate Trellis in production for up to 30 days. While a version is under BSL-1.1, offering Trellis or a substantially derived product to third parties as a commercial hosted service or embedded product requires a commercial license. Each version converts to the Apache License 2.0 three years after first public distribution under BSL-1.1.

For commercial licensing, see the contact address in [LICENSE](LICENSE). The [LICENSE](LICENSE) text governs; this summary does not.

Versions published before the switch remain available under the MIT License. Third-party material keeps its own terms: bundled fonts under `web/fonts/` (SIL OFL), Feature Factory fixtures under `tests/fixtures/extraction/`, and the Candle/Voyage embedding port ([upstream attribution](src/search_embed/licenses/README.md)).

## Documentation map

**User and operator guides**

- [Quickstart](docs/quickstart.md) — install, web app, MCP setup, producers, rules, and reading results
- [Known limitations](docs/known-limitations.md) — evidence gaps, macro limits, performance, and platform limits
- [Set up coding agents](docs/agent-install.md) — `trellis install`, manual MCP configs, Antigravity, events and turn-grading hooks
- [Semantic producers](docs/producers.md) — pinned SCIP indexers, trust profiles, automatic re-runs, resident servers, upgrades
- [Daemon, web server, and storage operations](docs/daemon-operations.md) — lifecycle, detached `serve`, token rules, `trellis gc`
- [Local semantic-search model and vector cache](docs/semantic-search-local-cache.md) — `trellis model`, `config.toml`, restart steps, memory tuning
- [Starter architecture rule templates](docs/rules-starter-templates.md) and [Architecture rules contract](docs/rules.md)
- [Telemetry](docs/telemetry.md) — opt-in OTLP span export
- [Release builds](docs/releases.md) — building, qualifying, and dogfooding releases

**Architecture and ratified contracts**

- [Architecture overview (`SPEC.md`)](SPEC.md) — what is built, what is still a sketch, and contract pointers
- [Local topology](docs/local-topology.md) — threat model (T00), storage (T02), daemon ownership (T03–T06), producers (T09)
- [Read-only stdio MCP contract](docs/mcp-readonly-pilot-contract.md) and [0.3 Explore-first design](docs/design/1744-explore-first-surface.md)
- [Semantic evidence contract v1](docs/semantic-evidence/contract-v1.md), [Owner decisions](docs/semantic-evidence/decisions/README.md), and [Contract amendments](docs/amendments/README.md)

**Development and integrations**

- [Repository tools](tools/README.md) — heavy-run lease, `tools/test-selected`, MCP fixture blessing, re-import identity harness
- [Trellis for Herdr](herdr-mod/README.md)
- [Feature Factory operations](docs/feature-factory.md)
