# Trellis — Architecture Spec

**Status:** non-normative architecture overview of Trellis as built on `main` (updated for Trellis 0.3). It states what is built, what remains a sketch, and where each ratified contract lives. Where this overview disagrees with a ratified record, the ratified record wins:

- [Local topology](docs/local-topology.md)
- [Semantic evidence contract v1](docs/semantic-evidence/contract-v1.md) and [owner decisions](docs/semantic-evidence/decisions/README.md)
- [MCP wire contract](docs/mcp-readonly-pilot-contract.md) and [0.3 Explore-first design](docs/design/1744-explore-first-surface.md)
- Per-feature contracts linked in §0
- [Contract amendments](docs/amendments/README.md)

Trellis is a local code index, diagram-first code browser, and MCP server for one developer and their coding agents. It indexes JavaScript, TypeScript, Rust, Java, and Python without executing repository code, shows architecture, file sizes, classes, and static call sequences in a web app, and answers the same questions over stdio MCP. Every answer states what it can prove and what it cannot. Start with the [Quickstart](docs/quickstart.md) and [Known limitations](docs/known-limitations.md).

---

## 0. Current state and precedence

### What is built

| Area | What exists | Contract or guide |
| --- | --- | --- |
| Daemon and stores | One per-user daemon is the sole writer of every checkout's index and request queue. One checkout worker per active checkout reconciles, watches, publishes, retains revisions, and runs GC. Indexes are per checkout (each Git worktree has its own), outside the checkout, and disposable. | [Local topology](docs/local-topology.md) T01–T08; Decisions [0006](docs/semantic-evidence/decisions/0006-revision-retention-and-index-gc.md)–[0009](docs/semantic-evidence/decisions/0009-checkout-worker.md) |
| Native (syntax) evidence | tree-sitter extraction for JavaScript, TypeScript, Rust, Java, and Python: declarations, call sites, control regions, and structural references. Never runs repository code. | [Contract v1](docs/semantic-evidence/contract-v1.md); [Decision 0020](docs/semantic-evidence/decisions/0020-typescript-language.md) |
| Semantic evidence | SCIP import for all five languages from pinned producers via `trellis producer`, optional automatic re-runs, and resident delta servers for all four producers; explicit freshness labels on every answer. See §6. | [Contract v1](docs/semantic-evidence/contract-v1.md); [T09](docs/local-topology.md#t09--semantic-producer-orchestration-21); [Decision 0017](docs/semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md); [Semantic producers](docs/producers.md) |
| MCP server (0.3) | `trellis mcp`, a read-only stdio client of the daemon exposing three tools (`trellis_explore`, `trellis_search`, `trellis_show`), the `trellis_propose_rules` prompt, four bundled skills, and events. See §8. | [MCP tools reference](docs/mcp-tools.md); [MCP contract](docs/mcp-readonly-pilot-contract.md); [#1744 design](docs/design/1744-explore-first-surface.md) |
| Agent setup | `trellis install`, `uninstall`, and `doctor` register `trellis mcp`, manage the instruction block, and install `events` and `grade` hooks for supported clients. | [Set up coding agents](docs/agent-install.md); [amendment #1378](docs/amendments/local-topology/1378-agent-install.md) |
| Web app | Authenticated loopback browser app: **Diagrams** (Architecture, Treemap, Sequence, Classes, Deviations), **Files** (cached file tree, read-only source, symbol outline, live Git diff labelled as not indexed), and **Inspector**. See §9. | [Viewer shell](docs/viewer-shell.md); [Files](docs/files-view.md); [workbench design packet](docs/design/workbench/README.md) |
| Architecture rules | Human-reviewed layers, access rules, and exceptions in `.trellis/rules.toml`, checked by CLI, MCP, and the Architecture view. Only the Architecture view writes the file, after diff preview and confirmation. | [Rules contract](docs/rules.md) |
| Apps and endpoints | Detected and authored apps inside a checkout, and HTTP endpoints matched between them from structural evidence. | [Architecture view](docs/architecture-view.md) |
| Metrics | Size and complexity metrics computed at view time from pinned source and native facts; drive Treemap and heat colors. | [Metrics](docs/metrics.md); [Treemap](docs/treemap.md) |
| Symbol search | `trellis_search` ranks declarations by exact/literal name (`name`), lexical + optional local `voyageai/voyage-4-nano` embeddings (`meaning`), or the exact name if there is one, else by meaning (`auto`). No literal text search over source. | Decisions [0013](docs/semantic-evidence/decisions/0013-symbol-search-trigram-prefilter.md) and [0018](docs/semantic-evidence/decisions/0018-semantic-symbol-retrieval.md); [Local model and cache](docs/semantic-search-local-cache.md) |
| Herdr mod | Herdr app mod showing Architecture, Sequence, and Deviations in a pane beside coding agents via `trellis api`. | [`herdr-mod/`](herdr-mod/README.md) |
| Telemetry | Opt-in OTLP/HTTP protobuf trace span export. Off unless an endpoint is set. | [Telemetry](docs/telemetry.md) |
| Releases | Versioned binaries for ARM64 macOS (with Metal) and x86-64/ARM64 Linux (glibc 2.31+, CPU-only). | [Release builds](docs/releases.md) |

### What is still a sketch

Nothing below is built. Each needs its own contract and acceptance before implementation starts:

- **ACP client sessions** and **embedded terminal tabs** over an owned PTY service ([terminal workbench contract](docs/terminal-workbench-contract.md)).
- **Packaged desktop shell** (Tauri, React). The shipped web app is plain JavaScript and CSS embedded in the binary.
- **Versioned diagram artifacts** and agent-authored explanatory diagrams.
- **Literal text search** over cached source.
- **LSP or compiler overlays** ([assessment](docs/lsp-integration-plan.md)).
- **Database connections and ERD** (§10), and **diagram edits as agent change requests** (§11).

### Retired

The Tools tab, saved views, notes, and one-shot Jev/ACP answer adapters were retired by owner ruling (2026-10-24, [#305](https://github.com/SquashMerge/trellis/issues/305)). Legacy files stay in place and are ignored.

### History

Earlier sections of this spec (first Rust daemon slice, per-checkout leader sketch, illustrative schema) live unchanged in [docs/research/spec-history.md](docs/research/spec-history.md). The historical September 2026 agent proposal is in [docs/agent-integration-plan.md](docs/agent-integration-plan.md), and early experiments live under [docs/research/](docs/research/README.md).

## 1. Scope

| Phase | Scope | State |
| --- | --- | --- |
| 1. Read | File/method browsing, static sequences, class diagrams, architecture and rules, metrics, symbol search, and the same evidence over MCP | Built (§0) |
| 2. Data | Database connection, ERD, and `mapsTo` links from entity types to tables | Sketch (§10) |
| 3. Author | Edit generated Mermaid, diff structure, ask an agent to change code, re-index | Sketch, not scheduled (§11) |

**Non-goals:** no text editor (agents edit), no debugger, no attempt to be an IDE. The file viewer is read-only.

## 2. The central design decision

**The codebase is the source of truth. The index is derived.** Whenever the index and code disagree, the code wins and the index is rebuilt.

The index exists for three reasons: traversals ("who reaches this function") need a queryable graph; recursive sequence expansion needs low latency; and human-authored architecture rules (`.trellis/rules.toml`) live in the checkout rather than in code syntax.

### The discipline that keeps this honest

- **Derived state is disposable:** per-checkout indexes, the shared fact cache, and the shared vector cache are deletable caches rebuilt from source — never migrated ([T02](docs/local-topology.md#t02--locations-and-store-responsibilities)).
- **Atomic validated publication:** failed extraction, cancellation, or commit errors leave the previous validated head readable; failures are typed, never partial results.
- **Pinned answers:** every result carries `{indexGeneration, indexRevision}`. Callers can pin follow-up reads with `expectedBasis`; stale pins fail `revision_conflict` and never silently fall back to head.
- **No silent source writes:** indexing writes nothing into the source tree (only the workspace UUID in the Git directory). `.trellis/rules.toml` edits from the Architecture view and `trellis install` are explicit, previewed, and confirmed.

## 3. Stack

**Implemented:** one Rust binary (`trellis`) contains the daemon, CLI, MCP server, and embedded web app.

| Concern | Choice |
| --- | --- |
| Parsing | Native tree-sitter bindings |
| Store | SQLite (`rusqlite`, bundled) with rollback journals, not WAL |
| File watching | `notify` crate, backed by periodic full reconciliation |
| Semantic artifacts | SCIP decoded and joined to native evidence in-process |
| Search embeddings | Candle running `voyageai/voyage-4-nano` locally (Metal on macOS release builds, CPU elsewhere) |
| Web app | Plain JavaScript, CSS, and SVG embedded in the binary; no framework, no CDN |
| Structure rendering | Generated Mermaid from revision-bound DTOs rendered by locally served, pinned Pele ([Decision 0014](docs/semantic-evidence/decisions/0014-pele-structure-rendering.md); provenance in [`web/vendor/README.md`](web/vendor/README.md)); layout positions are not pinned across revisions |

**Sketch:** Tauri 2, React, `portable-pty` + xterm.js, and an ACP client library belong only to the unbuilt sketches in §0.

## 4. Processes and connection modes

```mermaid
flowchart LR
  BROWSER[Web app] -->|loopback HTTP, bearer token| DAEMON[Per-user Trellis daemon]
  AGENT[Coding agent client] -->|launches, stdio MCP| MCP[trellis mcp, one per agent session]
  MCP -->|Unix socket| DAEMON
  CLI[trellis CLI] -->|Unix socket| DAEMON
  HERDR[Herdr mod pane] -->|trellis api or loopback HTTP| DAEMON
  DAEMON -->|sole writer| INDEX[(Per-checkout index and request queue)]
  DAEMON --> CACHES[(Shared fact cache and vector cache)]
  DAEMON -->|explicit or approved runs only| PRODUCER[Semantic producer]
```

- **One daemon per OS user** serves all checkouts and worktrees, starts on demand, and is the sole index writer. The CLI, browser, and MCP never open an index themselves, not even as a fallback ([T03](docs/local-topology.md#t03--use-locks-daemon-ownership-and-reads), [Decision 0008](docs/semantic-evidence/decisions/0008-daemon-sole-writer.md)).
- **One checkout worker per active checkout** owns reconciliation, watching, publication, the request queue, retention, and GC ([Decision 0009](docs/semantic-evidence/decisions/0009-checkout-worker.md)).
- **`trellis mcp`** is launched by the agent client and exits with it. Calls answer for the launch checkout unless they name another verified local Git checkout ([Decision 0007](docs/semantic-evidence/decisions/0007-user-daemon-and-workspace-selection.md)).
- **`trellis serve`** serves the web app on loopback only with bearer auth plus Host and Origin checks; stopping `serve` leaves the daemon running.
- **Threat model:** [Local topology T00](docs/local-topology.md#t00--threat-model) — the security boundary is the OS user. Trellis starts no agent and supervises only the producers it spawns.

## 5. The semantic model

Two evidence tiers stay distinct on every surface:

- **Syntax evidence:** declarations, call sites, control regions, and structural references measured by native extractors with source ranges.
- **Semantic evidence:** compiler-grade call/reference bindings imported from SCIP, joined to measured sites, and labelled with producer and freshness.

Core invariants:

- **Identity:** declarations use stable syntax IDs (`sid:v1:`); call sites and control regions use per-document occurrence IDs (`occ:v2:`). SCIP symbols are bindings, never node IDs ([Contract v1](docs/semantic-evidence/contract-v1.md#stable-identifiers), Decisions [0003](docs/semantic-evidence/decisions/0003-per-document-occurrence-ids.md), [0015](docs/semantic-evidence/decisions/0015-native-hash-based-identity.md)).
- **Mandatory provenance:** every item reports tier, producer, and freshness using explicit categories, never numerical confidence scores.
- **Binding is not runtime dispatch:** a resolved declaration does not prove runtime dispatch; general references and passed callbacks are never turned into calls ([Dispatch](docs/semantic-evidence/contract-v1.md#dispatch)).
- **Static sequences:** source ranges give lexical order, never runtime execution traces.
- **Name matches are labelled:** syntax incoming calls ([Decision 0012](docs/semantic-evidence/decisions/0012-incoming-calls-syntax-tier.md)), class candidates, and HTTP endpoint matches are evidence, never proof.
- **Agents cannot create measured facts:** agents select, explain, and propose diffs; they never add index edges.

## 6. Extraction and semantic enrichment

### 6.1 Native extraction

Native extractors cover JavaScript, TypeScript, Rust, Java, and Python with bounded parsing and zero code execution. Per-language limits live in [Known limitations](docs/known-limitations.md).

### 6.2 Semantic producers

Semantic evidence comes from pinned SCIP producers ([Decision 0017](docs/semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md) and its [amendments](docs/amendments/0017-conformance-corpus-storage-and-producers/)):

| Language | Producer |
| --- | --- |
| JavaScript, TypeScript | `scip-typescript` |
| Rust | `rust-analyzer` |
| Java | `scip-java` |
| Python | `pyrefly` |

Trellis accepts only pinned versions (see [Semantic producers](docs/producers.md)). Unimported languages stay syntax-only; Trellis never guesses call targets.

### 6.3 What runs, and under which approval

Rules live in [Local topology T09](docs/local-topology.md#t09--semantic-producer-orchestration-21):

- **Always automatic:** native capture/extraction/publication for watched checkouts and rejoin of already-imported evidence ([native-first publication](docs/semantic-evidence/contract-v1.md#native-first-publication-and-older-basis-reads-620)). Neither runs repository code or producers.
- **Explicit:** manual producer runs (`trellis producer plan` + `run --plan-sha256`). Default `--trust restricted` runs no repository code; `--trust trusted` allows unsandboxed build logic (required for `rust-analyzer`). Runs work in a private copy of the indexed files, except trusted `scip-java`, which builds in the checkout itself ([amendment #1528](docs/amendments/local-topology/1528-trusted-java-in-checkout.md)).
- **Explicit external import:** `trellis semantic import` and `trellis producer pickup` (watches a configured artifact file, never runs a producer).
- **Opt-in and approved automatic re-runs:** off by default; requires both `.trellis/producers.toml` and an approval from a manual run ending `imported` ([T09 automatic re-runs](docs/local-topology.md#automatic-producer-re-runs-660)).
- **Opt-in and approved resident servers:** with `resident = true`, all four producers (`scip-typescript`, `rust-analyzer`, `pyrefly`, and Gradle trusted `scip-java`) have resident modes. An approved automatic run may then keep the producer process and emit [delta batches](docs/amendments/contract-v1/1416-delta-batches.md) after an edit, with periodic full runs to reconcile. This needs a driver qualified for the build target (amendments [#1420](docs/amendments/local-topology/1420-resident-producer-servers.md), [#1417](docs/amendments/0017-conformance-corpus-storage-and-producers/1417-delta-mode-pin.md), [#1419](docs/amendments/0017-conformance-corpus-storage-and-producers/1419-rust-delta-mode-pin.md), [#1508](docs/amendments/0017-conformance-corpus-storage-and-producers/1508-pyrefly-delta-mode-pin.md), [#1547](docs/amendments/0017-conformance-corpus-storage-and-producers/1547-java-delta-mode-pin.md), [#1558](docs/amendments/0017-conformance-corpus-storage-and-producers/1558-delta-mode-per-target.md); on unqualified targets `scip-typescript` falls back to full results, [#1575](docs/amendments/0017-conformance-corpus-storage-and-producers/1575-typescript-full-on-unqualified-targets.md), and the others use their batch command).
- **Only on request:** `trellis producer install <producer>` and `trellis model install`. Nothing downloads implicitly.

The watcher, MCP server, browser, and daemon launch never start a producer outside those approved automatic runs.

### 6.4 Freshness

After an edit, changed-file semantic evidence is `stale` and no longer applies, and other files of affected producers are `possiblyStale` (or `catchingUp` during rejoin/scheduled auto-run). Older evidence is never presented as current ([Contract v1](docs/semantic-evidence/contract-v1.md#basis-and-freshness), Decisions [0002](docs/semantic-evidence/decisions/0002-publication-rejoin.md), [0005](docs/semantic-evidence/decisions/0005-same-generation-producer-drift.md), [Quickstart](docs/quickstart.md#7-read-the-results)).

### 6.5 What the agent contributes

Agents choose scope, explain paths, and propose `.trellis/rules.toml` diffs for human review. Agent output stays separate from measured evidence and is never auto-applied.

## 7. The index

### 7.1 Construction

1. **Capture:** walk the checkout using ignore rules without following symlinks; record source bytes and hashes. Watcher events are hints; periodic full reconciliation closes gaps.
2. **Extract:** run tree-sitter per file into a per-user shared fact cache keyed by content hash so new worktrees parse only unseen files.
3. **Publish:** commit graph rows, captured source, input inventory, and new revision in one atomic transaction.
4. **Catch up:** publish semantic evidence for the new revision separately while labelling unchanged documents' prior evidence.

See [T05](docs/local-topology.md#t05--watch-capture-reassembly-and-publication) and Contract v1.

### 7.2 Maintenance and storage

Daemon ownership, request queue, watcher, rebuild, revision retention (15-minute grace), and hourly guarded GC are specified in [T02](docs/local-topology.md#t02--locations-and-store-responsibilities)–[T06](docs/local-topology.md#t06--rebuild-and-cleanup) and [Decision 0006](docs/semantic-evidence/decisions/0006-revision-retention-and-index-gc.md). Storage contention is typed (`storage_busy`) and retried. All derived state lives outside checkouts; schema changes recreate derived state rather than migrating it.

### 7.3 Prior art

- [SCIP](https://scip-code.org/) — semantic artifact format and indexers.
- [codegraph](https://github.com/colbymchenry/codegraph) — tree-sitter to SQLite with debounced watcher, content-hash reconciliation, and MCP.
- [salsa](https://docs.rs/salsa) — incremental memoized queries with cancellation.

## 8. Agent integration

### 8.1 What ships (Trellis 0.3)

Agents connect through `trellis mcp` (stdio), configured via `trellis install` or manually ([Set up coding agents](docs/agent-install.md)). Trellis 0.3 exposes three MCP tools ([MCP tools reference](docs/mcp-tools.md), [#1744 design](docs/design/1744-explore-first-surface.md)):

- **`trellis_explore`:** literal resolution and independently paged sections (`declaration`, `callers`, `callees`, `references`, `rules`, `endpoints`, `source`, `metrics`, `structure`) over `workspace`, `symbol`, `file`, `directory`, `endpoint`, `layer`, `app`, and `rule` targets. Compact by default (`detail: "full"` for proofs and provenance).
- **`trellis_search`:** declaration lookup by exact name, literal substring (`name`), or lexical + optional local embeddings (`meaning`, `auto` default), returning Explore-ready targets.
- **`trellis_show`:** asks open browser/Herdr viewers for the checkout to display a `symbol` (`sequence` or `class`) or `file` (`source` + `line`); changes only what viewers display.

The server also ships the `trellis_propose_rules` prompt, four bundled MCP skills, and MCP Events (with `trellis events pending` for prompt hooks). Every tool reads one validated snapshot, reports basis, tier, freshness, and completeness, and never indexes on request (except workspace activation), runs repository code, starts producers, or writes to the checkout. The CLI (`trellis --help`) remains for scripting and CI. Full wire contracts live in [docs/mcp-readonly-pilot-contract.md](docs/mcp-readonly-pilot-contract.md) and its [amendments](docs/amendments/mcp-readonly-pilot-contract/).

### 8.2 Authority

There are no agent grants, principals, or budgets. stdio has no network surface; the boundary is the OS user. Configuring MCP for an agent approves disclosing the indexed checkout to that agent and its provider. The browser bearer token is never given to agents, and `readOnlyHint` is not access control. Isolating a hostile agent requires a separate OS account or sandbox.

### 8.3 Sketches

ACP client sessions, embedded terminals, and versioned diagram artifacts remain sketches (§0; design constraints in [terminal workbench contract](docs/terminal-workbench-contract.md)). The shipped Herdr mod (§0) replaced the earlier Herdr adapter proposal in [docs/agent-integration-plan.md](docs/agent-integration-plan.md).

## 9. Rendering

The browser frame follows [Viewer shell](docs/viewer-shell.md), with per-view contracts in [Architecture](docs/architecture-view.md), [Treemap](docs/treemap.md), [Sequence](docs/sequence-slice-contract.md), [Classes](docs/class-diagram-contract.md), and [Files](docs/files-view.md).

Structure views generate Mermaid from revision-bound DTOs and render it with a locally served, exact-version-pinned Pele asset ([Decision 0014](docs/semantic-evidence/decisions/0014-pele-structure-rendering.md)):

| Concern | Rule |
| --- | --- |
| Projection | Project only admitted DTO facts; never infer calls, targets, dispatch, return values, or execution order from renderer capability. |
| Layout | Pele owns layout; positions are not pinned across revisions while selection and source evidence stay revision-bound. |
| Source identity | Map rendered elements back to measured Trellis IDs and source ranges; fail closed if Pele's mapping changes. |
| Read behavior | Keep click/keyboard navigation, deliberate expand/collapse, inspector detail, guards/alternates, unknown/partial labels, and snapshot checks. Undrawable DTO shapes fail visibly. |
| Browser safety | App-owned options, local assets under CSP, bounded Mermaid/SVG work, text-only repository labels, `textContent` errors, and [DESIGN.md](DESIGN.md) tokens. |

Diagram size is capped by product design: past roughly 150 boxes a class diagram is unreadable (seeded queries with deliberate expansion and visible omission notices). Sequence lifelines, messages, notes, and control frames preserve measured call order, boundaries, guards, alternates, and exits.

## 10. Database and ERD (sketch)

Not built or scheduled.

- Core differentiator is joining the data graph to the code graph (`mapsTo` edges from ORM metadata such as JPA/Hibernate, SQLAlchemy, Prisma, ActiveRecord, Ecto), not a standalone ERD.
- Per-engine catalog queries rather than a leaky abstraction; undeclared foreign keys must be labelled as inferred (dashed).
- Security boundary: drivers run in the daemon, credentials stay in the OS keychain, and agents receive introspected schema only — never a raw connection. Credentials are never stored in Trellis state or the repository, and the web app never sees a connection string.
- Any later data sampling is a narrow MCP tool, off by default: read-only transaction, statement timeout, row cap, and tables allowlisted per connection.

## 11. Later direction — Mermaid edits to agent change requests (not scheduled)

Phase 1 structure views are read-only. If authoring is ever scheduled:

1. Diff original revision-bound Mermaid and user-edited Mermaid structurally (not by layout/whitespace) into a bounded, typed change-request vocabulary.
2. Anchor existing elements to stable indexed identities; reject stale bases or ambiguous changes.
3. Preview and require explicit approval before handing the structured request to an agent (agents edit source; Trellis does not). Never silently run an LSP or other provider.
4. Re-index after edits and report applied, partially applied, and diverged changes with source evidence.

Never regenerate a file wholesale or add protected regions or generated-code markers. Phases 2 and 3 need their own product criteria and permission review first.

## 12. Build order

| Slice | State |
| --- | --- |
| A. Per-checkout read-only MCP | Built (§8) |
| B. Bounded snapshot text search | Sketch (§0) |
| C. Versioned diagram artifacts | Sketch (§0) |
| D. Workbench terminals | Sketch (§0) |
| E. ACP client integration | Sketch (§0) |
| F. Herdr integration and multi-project UI | Herdr mod built (§0); terminal attach and adapter are not |
| G. Multi-language semantic import | Built (§6) |

Current sequencing lives in [GitHub milestones](https://github.com/SquashMerge/trellis/milestones).

## 13. Risks

- **Readability:** dense auto-generated diagrams fail by being unreadable; default to compact detail and deliberate expansion.
- **Loud degraded evidence:** always show per-language evidence tier, basis, freshness, and completeness on every surface.
- **Many live checkouts:** scale index cost to changed files across concurrent worktrees, exit idle processes, and reclaim unused derived indexes.
- **Producer coverage variance:** validate each pinned producer against the language, position encoding, roles, and relationships its adapter needs.
- **Protocol variance:** pin and test the MCP versions and capabilities each client actually supports.
