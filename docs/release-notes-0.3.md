# Trellis 0.3.0 release notes

**Version:** `0.3.0`. **Release date:** unreleased.

Trellis 0.3 replaces the old MCP catalog with `trellis_explore`, `trellis_search`, and `trellis_show`, giving coding agents compact answers and per-answer completeness. Teams enforcing architecture rules gain access rules, endpoint centralization, `rules diff`, pre-edit checks, starter templates, and a turn-grading hook. Opt-in resident servers keep Rust, Python, TypeScript, and Gradle Java semantic evidence current seconds after edits. Upgrading from [0.2.4](release-notes-0.2.4.md) breaks MCP tool names, indexes, Python/Java producer pins, and some rules—read **Before you upgrade** first.

## Before you upgrade

- **Stop the daemon:** run `trellis daemon stop` first, then install `trellis`, `trellis-rust-analyzer-driver`, and `trellis-pyrefly-driver` together on `PATH`.
- **Update prompts, skills, and permissions:** the 15 old MCP tools and `trellis mcp --tools` are gone, leaving `trellis_explore`, `trellis_search`, and `trellis_show` (using Explore targets); `--tools` now errors.
- **Run `trellis install` again** to update MCP entries, instruction blocks, and hooks.
- **Indexes rebuild on first use** (new schema, `native-v21`, unignored `build/` capture, [#1651](https://github.com/SquashMerge/trellis/issues/1651)). Retained batches retry; replace `scip-python` with `pyrefly` (`1.6.0-dev.2`, [#1506](https://github.com/SquashMerge/trellis/issues/1506)), upgrade `scip-java` to `0.14.2` (trusted runs build and `clean` in place, [#1528](https://github.com/SquashMerge/trellis/issues/1528)), and run changed producers once manually to re-approve automatic runs.
- **Changed rules behaviour:** `$`-prefixed rule IDs fail `invalid_rules` ([#1263](https://github.com/SquashMerge/trellis/issues/1263)); nested Cargo workspaces become separate apps outside root layers unless claimed ([#1569](https://github.com/SquashMerge/trellis/issues/1569)); a rule fails when it cannot be evaluated completely; calls in closures and unnamed JavaScript/TypeScript functions belong to the enclosing function, so forbidding calls can report new deviations.

### Old MCP tool to 0.3 call

| Old tool | 0.3 call |
| --- | --- |
| `trellis_workspace_describe` | `trellis_explore {target: ".", kind: "workspace", aspects: ["declaration"]}` (CLI: `trellis status --coverage-documents`) |
| `trellis_find_symbols` (`query` / `lookupKey`) | `trellis_search {match: "name"}` / `trellis_explore` (`symbol`) |
| `trellis_search_symbols` | `trellis_search {match: "meaning"}` (or default `match: "auto"`) |
| `trellis_declaration` | `trellis_explore` (`symbol`, `declaration`; `source` for body) |
| `trellis_outgoing_calls` | `trellis_explore` (`symbol`, `callees`) |
| `trellis_incoming_calls` | `trellis_explore` (`symbol`, `callers`) |
| `trellis_read_source` | `trellis_explore` (`file` or `symbol`, `source`) or your own file reader |
| `trellis_call_graph` | None for multi-hop in MCP (page `callers`/`callees` hop by hop, or CLI `trellis query --seed`) |
| `trellis_references` | `trellis_explore` (`references` on `file`/`directory`/`layer`/`app`; `structure` for `groupBy`) |
| `trellis_rules_check` | `trellis_explore` (`workspace` or `app`, `rules`; CLI: `trellis rules check`) |
| `trellis_rules_explain` | `trellis_explore` (`rule` with `instance` from `nextCall`) |
| `trellis_endpoints` | `trellis_explore` (`workspace`/`app`/`endpoint`, `endpoints`; `callers`/`callees` on `endpoint`) |
| `trellis_metrics` *(0.3 candidate)* | `trellis_explore` (`workspace`/`app`/`layer`/`directory`/`file`, `metrics`; CLI: `trellis metrics`) |
| `trellis_rules_for` *(0.3 candidate)* | `trellis_explore` (`file`, `rules`, including prospective files; CLI: `trellis rules for`) |
| `trellis_rules_diff` *(0.3 candidate)* | CLI only: `trellis rules diff` |
| `trellis_show` *(retargeted)* | `trellis_show {target, kind?, view?, line?}` using Explore targets |

### Losses without a replacement

- **Callers over several steps in one call:** `trellis_call_graph` is gone; page `callers`/`callees` hop by hop or use `trellis query --seed`.
- **Choosing the producer:** `semanticProducerId` is gone from MCP (`trellis query --semantic-producer-id` stays in the CLI).
- **Status filter for rule results:** removed; deviations still page first.
- **Directory or package sums for a narrow part of a checkout above the work limit:** `structure` reads the published core and returns `bounded_work`, with no scoped fallback.

## What is new

### Ask about code

- `trellis_explore`, `trellis_search` (`auto`, `name`, `meaning`), and `trellis_show` default to compact answers, queue concurrent calls in FIFO order, and support `--text-results` (pages under 10 KB for text-only clients like Antigravity, [#1825](https://github.com/SquashMerge/trellis/issues/1825); [MCP tools](mcp-tools.md)).
- Calls and references report per-answer completeness (`complete`, `partial`, or `textual` with `gapCandidates` for callers) on sections and first rows ([#1674](https://github.com/SquashMerge/trellis/issues/1674), [#1795](https://github.com/SquashMerge/trellis/issues/1795)).
- Closure and unnamed JS/TS calls roll up (`inClosure`); Rust measures `tracing`/`log` macros and `matches!` natively and surfaces macro-written calls via resident `rust-analyzer` (`inMacro`, [#1690](https://github.com/SquashMerge/trellis/issues/1690)). Explore adds Rust re-exports, associated items, dynamic `import()`/`require()`, callable `metrics`, four skills, MCP Events, and `trellis events pending` hooks.

### Check architecture rules

- `[[access_rules]]` (packages, npm scopes, layers, Rust paths like `std::fs`, `within = "forbid_calls"`, `declare_only_in`), `[[centralize]]`, `production = false` (`$non_production`), `unassigned = "forbid"` (`$unassigned`), path-reach sites, and local rules files for nested Cargo workspaces ([rules guide](rules-guide.md)).
- `trellis rules diff` (revisions, `--base-workspace`, `--patch`), `trellis rules for`, prospective `file` targets, `trellis hook grade` for Claude Code and Codex, seven [starter templates](rules-starter-templates.md), and `trellis:rules` summary blocks.

### Look at diagrams

- `trellis_show` accepts Explore targets to open Sequence, Class, or source lines in browser tabs and Herdr panes.
- Sequence and Architecture add Rust `reqwest`/`ureq`/`hyper` clients ([#1274](https://github.com/SquashMerge/trellis/issues/1274)), local route wrappers ([#1476](https://github.com/SquashMerge/trellis/issues/1476)), nested workspace apps, and shared CSS palette tokens across web and Herdr.

### Keep evidence current

- **Opt-in resident servers:** `resident = true` in `.trellis/producers.toml` keeps `rust-analyzer`, `pyrefly`, `scip-typescript`, or Gradle `scip-java` warm for delta imports (`quietSecs` `2`, `minIntervalSecs` `5`; [producers](producers.md#resident-servers)), copying unaffected inherited documents from the head ([#1656](https://github.com/SquashMerge/trellis/issues/1656)).
- **Producers:** `pyrefly` resolves `uv`/Poetry workspaces; `scip-java` `0.14.2` resolves wrappers/JDKs and drops generated outputs; `rust-analyzer` reuses Cargo build data ([#1414](https://github.com/SquashMerge/trellis/issues/1414)), covers up to 16 nested workspaces, defaults memory to 8–16 GiB (half of RAM), and follows manual runs with a resident pass; `scip-typescript` follows `tsconfig.<name>.json` references and warns on low coverage.

### Install

- `trellis install`, `uninstall`, and `doctor` configure MCP entries, instruction blocks, and `--hooks` (`events`, `grade`) for Claude Code, Codex, Cursor, Copilot, and OpenCode with previews ([Set up coding agents](agent-install.md)).
- `OTEL_EXPORTER_OTLP_ENDPOINT` exports MCP and daemon spans without repository content ([Telemetry](telemetry.md)).

## Notable fixes

- **Indexing and watching:** symlinks, FIFOs, and symlinked configs emit diagnostics instead of failing; `notify` 9 ignores `.git/index.lock` and ignored build outputs to prevent false `catchingUp`.
- **Producers and memory:** duplicate symbol keys drop only that key; `scip-java` handles tabs, Lombok ranges, stdout errors, and macOS bash 3.2 warnings; Linux `rust-analyzer` records per-target versions; shared per-document native row identities eliminated 985 MiB across 19.4M copies at the large cohort's Read A peak ([#1431](https://github.com/SquashMerge/trellis/issues/1431)).
- **Queries, browser, and Rust:** Explore callers, references, and grouped explain stay within 5 s; rules edits wake the worker promptly; empty filters report `noFileSelected`; multi-module `#[path]` files and `serde` attributes stop giving false `complete`; source menus survive refreshes; Rust resolves `use path::{self, …}`, glob leaves, `cfg_if!` modules, raw-identifier targets, and extern-prelude paths.

## Known limitations

See [known limitations](known-limitations.md) before relying on results. `complete` excludes aliases, function values, re-exports, dynamic dispatch, implicit calls, and proc macros (zero callers never proves unused code); macro-written Rust calls need resident `rust-analyzer` (128 MiB cap; macro-generated functions are not declarations); multi-module `#[path]` files resolve in one module only; multi-project `tsconfig.json` and Maven stay batch-only; Pyrefly may emit one target for un-narrowed unions or rebound names; Stage 1 performance targets remain unmeasured ([#1551](https://github.com/SquashMerge/trellis/issues/1551)).

## Install or upgrade

1. Run `trellis daemon stop`.
2. Install `trellis` and both drivers together on `PATH` ([Quickstart](quickstart.md#1-install), [Release builds](releases.md)).
3. Run `trellis install` ([Set up coding agents](agent-install.md)).
4. Run `trellis producer doctor` and re-run changed producers ([Upgrading Trellis](producers.md#upgrading-trellis)).
