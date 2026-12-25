# Trellis

Trellis is a local code index, code browser, and [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) server for one developer. It indexes JavaScript, TypeScript, Rust, Java, and Python locally without running repository code.

It answers four questions for people and coding agents:

- Who calls this function, and what does it call?
- Which files or packages reference this module?
- Which architecture rules apply, and what breaks them?
- What static sequence of calls and branches does a method contain?

Every answer states what it can prove and what it cannot. Trellis reports static snapshot evidence, never runtime traces.

## What an answer looks like

An agent asks who calls `verify_token` using `trellis_explore`:

```json
{
  "schemaVersion": 1,
  "target": "src/auth.rs::verify_token",
  "aspects": ["callers"]
}
```

Trellis answers with a compact, snapshot-pinned result (omitting quiet defaults such as `freshness: "fresh"`):

```json
{
  "schemaVersion": 1,
  "requestId": 1,
  "workspace": "/path/to/repo",
  "basis": { "indexGeneration": "0193a8b4-...", "indexRevision": 42 },
  "truncated": false,
  "data": {
    "resolved": { "kind": "symbol", "path": "src/auth.rs", "lookupKey": "src/auth.rs::verify_token" },
    "candidates": [],
    "sections": [
      {
        "aspect": "callers",
        "rows": [
          { "row": { "line": 28, "callerLookupKey": "src/http.rs::handle_request",
                     "list": { "scope": "nativeCalls", "status": "complete", "gapDocuments": 0 } } },
          { "row": { "line": 14, "callerLookupKey": "src/ws.rs::upgrade_session" } }
        ],
        "page": { "offset": 0, "nextOffset": null, "total": 2 },
        "meta": {
          "completeness": {
            "status": "complete", "boundSites": 2, "unprovenSites": 0, "gapDocuments": 0,
            "limits": ["aliases", "functionValues", "reExports", "dynamicDispatch", "implicitCalls", "procMacros"]
          },
          "defaults": {
            "type": "incoming_call", "language": "rust", "callerRole": "production",
            "calleeText": "verify_token", "bindingMatch": "boundHere", "evidenceTier": "semantic"
          }
        }
      }
    ],
    "omitted": [{ "reason": "not_requested", "aspects": ["declaration", "callees", "rules", "endpoints", "source"] }],
    "page": { "offset": 0, "nextOffset": null, "total": 1 }
  }
}
```

Even `status: "complete"` lists its exact `limits`: zero callers never proves a function is unused.

## Start in four commands

Install a [release binary](docs/quickstart.md#1-install) (ARM64 macOS 14+ with Metal; Linux x86-64/ARM64 glibc 2.31+ CPU-only) or build from source (`rust-toolchain.toml` pins Rust `1.99.1`):

```sh
cargo install --path . --locked                   # macOS ARM64 with Metal: add --features metal
mkdir -m 700 -p "$HOME/.trellis-private"
cd /path/to/your/repo
trellis serve --token-file "$HOME/.trellis-private/token"
```

Open `http://127.0.0.1:8877/` and load or paste the token file. Trellis indexes on first use and watches active checkouts without executing repository code. Ctrl-C stops `serve`; run `trellis daemon stop` to stop the per-user background daemon.

## Connect a coding agent

Run `trellis install --agents claude,codex` (also supports `cursor`, `copilot`, `opencode`; previews and asks first), or configure `trellis mcp --workspace /absolute/path/to/repo` directly. It is read-only, needs no browser token, and starts the daemon automatically.

Trellis 0.3 exposes three MCP tools:

- **`trellis_explore`**: inspect one `workspace`, `symbol`, `file`, `directory`, `endpoint`, `layer`, `app`, or `rule` across paged sections (`declaration`, `callers`, `callees`, `references`, `rules`, `endpoints`, `source`, `metrics`, `structure`).
- **`trellis_search`**: find declarations by exact name, literal substring, or meaning (lexical plus optional local embeddings), returning Explore-ready targets.
- **`trellis_show`**: display a symbol (`sequence` or `class`) or file (`source` + `line`) in an open browser viewer.

See [MCP tools reference](docs/mcp-tools.md) for inputs, defaults, limits, example answers, errors, and skills, and [Set up coding agents](docs/agent-install.md) for client configs and hooks.

## Capabilities and limits

- **Languages:** `.js`, `.mjs`, `.cjs`, `.ts`, `.tsx`, `.mts`, `.cts`, `.rs`, `.java`, `.py` (no `.jsx`; files over 2 MiB skipped by default).
- **Web app:** **Architecture**, **Treemap**, **Sequence**, **Classes**, **Deviations**, **Files** (cached source + live Git diff), and **Inspector**.
- **Semantic evidence (optional):** without a SCIP producer, calls stay unresolved syntax. Run `trellis producer doctor` for pinned indexers (`scip-typescript`, `rust-analyzer`, `scip-java`, `pyrefly`); see [Semantic producers](docs/producers.md).
- **Local semantic search (optional):** run `trellis model install` for local `voyageai/voyage-4-nano` embeddings in `trellis_search`, then restart the daemon; see [Local semantic search](docs/semantic-search-local-cache.md).
- **CLI and storage:** one per-user daemon owns disposable per-checkout indexes outside every repo (`trellis gc --report|--run`). The CLI (`trellis --help`) stays for scripting and CI.
- **Limits:** local single-user only; no editing or runtime traces. See [Known limitations](docs/known-limitations.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for build/test commands, `tools/test-selected`, Feature Factory, and the repository layout.

## License

Trellis is source-available under the [Business Source License 1.1](LICENSE) (`BUSL-1.1`).
You may use it in production free of charge if you are an individual, use it non-commercially
or for education or research, or are an organization (with affiliates) of no more than 5
employees and contractors, under US$5M annual revenue and under US$50M total outside funding.
Non-production use (reading, modifying, testing) is always free; anyone may also evaluate it in
production for up to 30 days. While a version is under the BSL, offering it, or a product
substantially derived from it, to third parties as a commercial hosted service or embedded
product is outside the free grant and needs a commercial license. Each version converts to the
Apache License 2.0 three years after it is first publicly distributed under BSL-1.1, and those
restrictions then end.
For commercial licensing, contact jason@squashmerge.ai. The [LICENSE](LICENSE) text governs; this
summary does not.

Versions published before the switch remain available under the MIT License. Third-party material
is not part of the Licensed Work: bundled fonts keep their own SIL OFL licenses under `web/fonts/`,
the Feature Factory fixtures (`tests/fixtures/extraction/inputs/feature-factory/` and
`tests/fixtures/extraction/feature-factory.*`) carry their original project's terms, and the
Candle/Voyage embedding adaptation retains its [upstream terms](src/search_embed/licenses/README.md).

## Documentation

- [Quickstart](docs/quickstart.md) — install, web app, MCP setup, producers, rules, and reading results
- [MCP tools reference](docs/mcp-tools.md) — `trellis_explore`, `trellis_search`, `trellis_show`, errors, and guarantees
- [Set up coding agents](docs/agent-install.md) — `trellis install`, manual configs, Antigravity, and hooks
- [Known limitations](docs/known-limitations.md) — evidence gaps, macro limits, performance, and platform limits
- [Semantic producers](docs/producers.md) — pinned SCIP indexers, automatic re-runs, and resident servers
- [Daemon and storage operations](docs/daemon-operations.md) — lifecycle, detached `serve`, tokens, and `trellis gc`
- [Local semantic search](docs/semantic-search-local-cache.md) — `trellis model`, `config.toml`, and memory tuning
- [Architecture rules](docs/rules.md) — reviewed layers, access rules, and exceptions in `.trellis/rules.toml`
- [Telemetry](docs/telemetry.md) — opt-in OTLP span export
- [Architecture overview (`SPEC.md`)](SPEC.md) — what is built, what is a sketch, and ratified contracts

See [docs/README.md](docs/README.md) for the full documentation index grouped by reader.
