# Trellis documentation index

The main Trellis documentation, grouped by reader. If you are new to Trellis, start with the [README](../README.md) and [Quickstart](quickstart.md).

## Users and developers

- [Quickstart](quickstart.md) — install Trellis, open the web app, connect an agent, add semantic evidence, and read results
- [Language and framework coverage](coverage.md) — native indexing, optional semantic producers, HTTP route and client patterns, and how to check your checkout
- [Known limitations](known-limitations.md) — evidence gaps, macro limits, performance observations, and platform limits
- [Semantic producers](producers.md) — pinned SCIP indexers, trust profiles, automatic re-runs, resident servers, project settings, and upgrades
- [Daemon, web server, and storage operations](daemon-operations.md) — daemon lifecycle, detached `serve`, browser tokens, and `trellis gc`
- [Local semantic-search model and vector cache](semantic-search-local-cache.md) — `trellis model`, `config.toml`, daemon restart, memory tuning, and diagnostics
- [Architecture rules guide](rules-guide.md) — write, check, and refine `.trellis/rules.toml`
- [Starter architecture templates](rules-starter-templates.md) — copy-paste `.trellis/rules.toml` examples by stack
- [Architecture rules contract](rules.md) and [compact rules output](rules-compact-output.md)
- [File -> method -> sequence workflow](file-method-sequence.md)
- [Class diagrams](class-diagrams.md) and [source/member navigation](member-navigation.md)
- [Automatic local Rust libraries](automatic-libraries.md)
- [Rust support](rust-support.md) and [Java and Python support](java-python-support.md)
- [Trellis for Herdr](../herdr-mod/README.md)

## Coding agents and MCP integrators

- [MCP tools reference (Trellis 0.3)](mcp-tools.md) — `trellis_explore`, `trellis_search`, `trellis_show`, inputs, defaults, limits, example answers, errors, and proof boundaries
- [Set up coding agents](agent-install.md) — `trellis install`, `uninstall`, `doctor`, manual client configs (Claude Code, Claude Desktop, Antigravity), MCP skills, events hook, and turn-grading hook
- [Read-only stdio MCP contract](mcp-readonly-pilot-contract.md) and [0.3 Explore-first design](design/1744-explore-first-surface.md)
- [Telemetry](telemetry.md) — opt-in OTLP/HTTP trace span export for MCP and daemon work

## Operators and release engineers

- [Release builds](releases.md) — supported targets, Linux/macOS candidate builds, qualification gates, installed-binary MCP dogfood, and stress lane
- [Feature Factory operations](feature-factory.md) — running GitHub-Issue-driven builds
- [Candle model parity](semantic-search-candle.md) and [evaluation set](semantic-search-eval/README.md)

## Contributors and reviewers

### Architecture and workflow

- [Contributing](../CONTRIBUTING.md) — build/test commands, `tools/test-selected`, and repository layout
- [Working rules](../AGENTS.md) ([CLAUDE.md](../CLAUDE.md)) — threat model, concurrency, and testing policy
- [Architecture overview (`SPEC.md`)](../SPEC.md) — what is built, what is a sketch, and where each contract lives
- [Interface direction (`DESIGN.md`)](../DESIGN.md) and [product context (`PRODUCT.md`)](../PRODUCT.md)
- [Repository tools](../tools/README.md) — heavy-run lease, selected tests, MCP fixture blessing, re-import identity harness, `rustc-check`
- [Resident drivers: rust-analyzer](../drivers/rust-analyzer/README.md) and [pyrefly](../drivers/pyrefly/README.md)
- [Browser acceptance tests](../tests/browser/README.md) and [curated property tests](../tests/property-testing.md)

### Ratified contracts, decisions, and amendments

- [Local topology (`T00`–`T09`)](local-topology.md) — threat model, storage locations, daemon ownership, watcher, GC, and producer orchestration
- [Semantic evidence contract v1](semantic-evidence/contract-v1.md), [Owner decisions (0001–0021)](semantic-evidence/decisions/README.md), and [Producer provisioning](semantic-evidence/producer-provisioning.md)
- [Contract amendments guide](amendments/README.md) (run `python3 tools/amendments.py --index` for the full list)
- [MCP wire contract](mcp-readonly-pilot-contract.md)
- [Architecture rules contract](rules.md) and [Architecture view contract](architecture-view.md)
- [Metrics v1 contract](metrics.md)
- [Daemon v1 and `trellis api`](daemon-v1.md)
- [Viewer shell](viewer-shell.md), [Files view](files-view.md), [Treemap](treemap.md), and [Read-only Git status](git-status.md)
- Feature slice contracts: [sequence](sequence-slice-contract.md), [class diagrams](class-diagram-contract.md), [quiet diagrams](quiet-diagram-contract.md), [member navigation](member-navigation-contract.md), [CWD tree](cwd-tree-contract.md), [design refresh](design-refresh-contract.md), [external Rust sources](external-rust-source-contract.md), [Rust slice](rust-slice-contract.md), [Java/Python slice](java-python-contract.md), [terminal workbench (not implemented)](terminal-workbench-contract.md)
- Standard-library catalogs: [Java](java-standard-library-catalog.md), [Node](node-standard-library-catalog.md), [Python](python-standard-library-catalog.md)

### Design packets and benchmarks

- Design packets under `docs/design/`: [Explore-first surface (#1744)](design/1744-explore-first-surface.md), [nested workspace apps (#1569)](design/1569-nested-workspace-apps.md), [producer evidence in native gaps (#1684)](design/1684-producer-evidence-in-native-gaps.md), [per-answer completeness (#1688)](design/1688-per-answer-completeness.md), [producer callness and paging (#1690)](design/1690-producer-callness-and-reference-paging.md), [inert macro literals (#1788)](design/1788-inert-macro-literals.md), [target-scoped reference completeness (#1789)](design/1789-target-scoped-reference-completeness.md), [completeness survives projection (#1790)](design/1790-completeness-survives-projection.md), [textual completeness (#1795)](design/1795-textual-completeness.md), [Strands decider](design/strands-decider-integration.md), and UI mockups ([workbench](design/workbench/README.md), [apps and deviations](design/apps-deviations/README.md))
- Tooling references: [metrics-bench](../tools/metrics-bench/README.md), [metrics-oracle](../tools/metrics-oracle/README.md), [rustc-check](../tools/rustc-check/README.md), [semantic-contract](../tools/semantic-contract/README.md), [synthetic-cohorts](../tools/synthetic-cohorts/README.md)

## Release notes and historical archive

- **Release notes:** [0.3.0 (not released yet)](release-notes-0.3.md), [0.2.4](release-notes-0.2.4.md), [0.2.3](release-notes-0.2.3.md), [0.2.2](release-notes-0.2.2.md), [0.2.1](release-notes-0.2.1.md), [0.2.0](release-notes-0.2.md), [0.1.2](release-notes-0.1.2.md), [0.1.1](release-notes-0.1.1.md), [0.1.0](release-notes-0.1.md)
- **Historical research and proposals:** [Research index](research/README.md), [SPEC history](research/spec-history.md), [0.2.x refactoring spec](refactoring/0.2.x-spec.md), [historical Sept 2026 agent integration plan](agent-integration-plan.md), [optional LSP assessment (not implemented)](lsp-integration-plan.md)
