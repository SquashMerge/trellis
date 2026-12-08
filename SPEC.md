# Trellis — Architecture Spec

**Status:** this is an overview of Trellis as it is on `main` (reviewed 2026-12-05, #1555). It
names what is built, what is still a sketch, and where each contract lives. It is not a
contract. Where it disagrees with a ratified record, the record wins and this file is the one
to correct. The ratified records are:

- the [local topology](docs/local-topology.md);
- [semantic evidence contract v1](docs/semantic-evidence/contract-v1.md) and the
  [decisions](docs/semantic-evidence/decisions/README.md);
- the [MCP contract](docs/mcp-readonly-pilot-contract.md);
- the per-feature contracts linked in §0;
- the [amendments](docs/amendments/README.md) to each of these.

Trellis is a diagram-first read surface over a codebase, for people and for coding agents.
Point it at a checkout and it indexes the code on your machine without running it. A web app
then shows the architecture, file sizes, classes and static call sequences, and an MCP server
answers the same questions for agents. Every answer says what it can prove and what it can't.
Start with the [quickstart](docs/quickstart.md) and the
[known limitations](docs/known-limitations.md).

---

## 0. Current state and precedence

### What is built

| Area | What exists | Contract or guide |
| --- | --- | --- |
| Daemon and stores | One per-user daemon is the only writer of each checkout's index and request queue. A checkout worker reconciles at startup, watches, publishes, and runs retention and cleanup. Indexes are per checkout (every Git worktree has its own), outside the checkout, and disposable. | [Local topology](docs/local-topology.md) T01–T08; Decisions [0006](docs/semantic-evidence/decisions/0006-revision-retention-and-index-gc.md)–[0009](docs/semantic-evidence/decisions/0009-checkout-worker.md) |
| Native (syntax) evidence | tree-sitter extraction for JavaScript, TypeScript, Rust, Java and Python: declarations, call sites, control regions and structural references. It never runs repository code. | [Contract v1](docs/semantic-evidence/contract-v1.md); [Decision 0020](docs/semantic-evidence/decisions/0020-typescript-language.md) |
| Semantic evidence | SCIP import for the same five languages from pinned producers, run through `trellis producer`; optional automatic re-runs and resident delta producers; freshness labels on every answer. See §6. | [Contract v1](docs/semantic-evidence/contract-v1.md); [local topology T09](docs/local-topology.md#t09--semantic-producer-orchestration-21); [Decision 0017](docs/semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md) |
| MCP server | `trellis mcp`, a stdio client of the daemon, with tools for symbols, source, calls, references, endpoints, rules and the viewer. See §8. | [MCP contract](docs/mcp-readonly-pilot-contract.md) |
| Agent setup | `trellis install`, `uninstall` and `doctor` register the MCP server, a usage block and, on request, the events prompt hook for the supported clients. | [Set up coding agents](docs/agent-install.md); [amendment #1378](docs/amendments/local-topology/1378-agent-install.md) |
| Web app | An authenticated loopback browser app. Diagrams has Architecture, Treemap, Sequence, Classes and Deviations; Files is a tree with a read-only source view; the Inspector shows the evidence for the selection. See §9. | [Viewer shell](docs/viewer-shell.md); [Files](docs/files-view.md); [workbench design packet](docs/design/workbench/README.md) |
| Architecture rules | Human-reviewed layers, access rules and exceptions in `.trellis/rules.toml`, checked by the CLI, MCP and the Architecture view. Only the Architecture view writes the file, after a diff preview and confirmation. | [Rules](docs/rules.md) |
| Apps and endpoints | Detected and authored apps inside a checkout, and HTTP endpoints matched between them from structural evidence. | [Architecture view](docs/architecture-view.md) |
| Metrics | Size and complexity metrics computed at view time from pinned source and native facts; they drive the Treemap and the heat colors. | [Metrics](docs/metrics.md); [Treemap](docs/treemap.md) |
| Symbol search | `trellis_search_symbols` ranks declarations by lexical match and, when the local model is installed, by embedding similarity. There is no literal text search over source. | Decisions [0013](docs/semantic-evidence/decisions/0013-symbol-search-trigram-prefilter.md) and [0018](docs/semantic-evidence/decisions/0018-semantic-symbol-retrieval.md); [local model and cache](docs/semantic-search-local-cache.md) |
| Herdr mod | A Herdr app mod that shows Architecture, Sequence and Deviations in a pane beside the agents. It reads the daemon through `trellis api`. | [`herdr-mod/`](herdr-mod/README.md) |
| Telemetry | Opt-in export of OpenTelemetry spans to an OTLP collector. Off unless an endpoint is set. | [Telemetry](docs/telemetry.md) |
| Releases | Versioned binaries for ARM64 macOS and for x86-64 and ARM64 Linux. | [Release builds](docs/releases.md) and the release notes beside it |

### What is still a sketch

Nothing in this list is built. Each needs its own contract and acceptance before work starts.
The later sections refer back to this list instead of repeating it.

- **ACP client sessions** (a conversation, tool and approval surface for an ACP harness such
  as Mimir) and **embedded terminal tabs** over an owned PTY service. The accepted design is
  the [terminal workbench contract](docs/terminal-workbench-contract.md).
- **A packaged desktop shell** (Tauri, React). The web app is plain JavaScript and CSS
  embedded in the binary.
- **Versioned diagram artifacts** that agents publish, and agent-authored explanatory diagrams.
- **Literal text search** over cached source.
- **LSP or compiler overlays** ([assessment](docs/lsp-integration-plan.md)).
- **Database connections and the ERD** (§10), and **diagram edits as agent change requests**
  (§11).

### Retired

The Tools tab, saved views, notes and the one-shot Jev/ACP answer adapters were retired by
owner ruling (2026-10-24, [#305](https://github.com/SquashMerge/trellis/issues/305)). Their
existing files stay in place and are ignored.

### History

The earlier text of this spec described the first Rust daemon slice, a per-checkout leader
design and an illustrative schema. Those sections are kept, unchanged, in
[docs/research/spec-history.md](docs/research/spec-history.md). The earlier agent
integration proposal is [docs/agent-integration-plan.md](docs/agent-integration-plan.md),
also historical. The first extraction and view-selection experiments are under
[docs/research/](docs/research/README.md).

## 1. Scope

| Phase | What it covers | State |
| --- | --- | --- |
| 1. Read | File and method browsing, static sequences, class diagrams, architecture and rules, metrics, symbol search, and the same evidence for agents over MCP | Built (§0) |
| 2. Data | A database connection, an ERD, and `mapsTo` links from entity types to tables | Sketch (§10) |
| 3. Author | Edit generated Mermaid, diff its structure, ask an agent to change the code, then re-index | Sketch, not scheduled (§11) |

**Non-goals.** No text editor: the agents edit. No debugger. No attempt to be an IDE. The
file viewer is read-only.

## 2. The central design decision

**The codebase is the source of truth. The index is derived.** If the index and the code
disagree, the code wins and the index is rebuilt.

The index exists because a pile of files cannot answer the questions Trellis asks:

- **There is no query language over a codebase.** "Which callers reach this function" is a
  traversal, and traversals need a structure to traverse.
- **Latency.** A sequence diagram is a recursive expansion. Resolved live against the files,
  that is many round trips.
- **Some facts are not in the code.** Reviewed architecture rules and exceptions are authored
  by people and kept in the checkout (`.trellis/rules.toml`), not in the index.

### The discipline that keeps this honest

- **Derived state is disposable.** The per-checkout index, the shared fact cache and the
  vector cache are caches: deletable, rebuilt from source, never authoritative and never
  migrated. An older or mismatched index is recreated. The locations and each store's
  lifetime are in
  [local topology T02](docs/local-topology.md#t02--locations-and-store-responsibilities).
- **Nothing unvalidated is published.** A publication is atomic. A failed extraction,
  cancellation or failed commit leaves the previous validated head readable. Failures are
  typed, never partial results.
- **Answers are pinned.** Every result carries its basis, `{indexGeneration, indexRevision}`.
  A caller may pin a later read to it; a stale pin conflicts and never falls back to the head.
- **Trellis writes nothing into the source tree during indexing.** The only topology write is
  the workspace UUID in the Git directory. Rules edits from the Architecture view and
  `trellis install` are explicit, previewed and confirmed.

## 3. Stack

**Implemented.** One Rust binary, `trellis`, holds the daemon, the CLI, the MCP server and
the embedded web app.

| Concern | Choice |
| --- | --- |
| Parsing | tree-sitter, native bindings |
| Store | SQLite (rusqlite), WAL |
| File watching | the `notify` crate, with periodic full reconciliation |
| Semantic artifacts | SCIP, decoded and joined to native evidence in-process |
| Embeddings for symbol search | Candle running `voyageai/voyage-4-nano` locally; Metal on macOS release builds, CPU elsewhere |
| Web app | Plain JavaScript, CSS and SVG served from the binary; no framework and no CDN |
| Structure rendering | Mermaid text generated from the revision-bound DTO, rendered by a locally served, exact-version-pinned Pele build ([Decision 0014](docs/semantic-evidence/decisions/0014-pele-structure-rendering.md); provenance in [`web/vendor/README.md`](web/vendor/README.md)) |
| Diagram layout | Pele; positions are not pinned across revisions |

**Sketch.** A Tauri 2 shell, a React front end, `portable-pty` with xterm.js for terminal
tabs, and an ACP client library are choices for the sketches listed in §0. None is a
prerequisite for anything that is built.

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

- **One daemon per user** serves every checkout and worktree. It starts on demand when a
  client attaches. It alone opens and writes each index; the CLI, the browser and MCP never
  open an index as a fallback
  ([T03](docs/local-topology.md#t03--use-locks-daemon-ownership-and-reads),
  [Decision 0008](docs/semantic-evidence/decisions/0008-daemon-sole-writer.md)).
- **One checkout worker per active checkout** owns startup reconciliation, the watcher,
  publication, the request queue, retention and cleanup
  ([Decision 0009](docs/semantic-evidence/decisions/0009-checkout-worker.md)).
- **`trellis mcp`** is launched by the agent client and exits with it. A call is answered for
  the launch workspace unless it selects another verified local Git checkout
  ([Decision 0007](docs/semantic-evidence/decisions/0007-user-daemon-and-workspace-selection.md)).
- **`trellis serve`** serves the web app on loopback only, with a bearer token, Host and
  Origin checks. Stopping `serve` leaves the daemon running.
- **Agents own their own lifecycle.** Trellis starts no agent, and it supervises only the
  producer processes it starts itself.

The threat model is
[local topology T00](docs/local-topology.md#t00--threat-model): the boundary is the OS user.

ACP sessions, an owned PTY service and embedded terminals are sketches (§0). Agents run in
their own terminal, in Herdr or in any MCP-capable client.

## 5. The semantic model

The model has two tiers, kept apart in every answer:

- **Syntax evidence** is what the code says: declarations, call sites, control regions and
  structural references, measured by the native extractors with source ranges.
- **Semantic evidence** is what a compiler-grade producer resolved: which declaration a call
  or reference binds to. It is imported, joined to measured call sites, and labelled with its
  producer and freshness.

The rules that hold everywhere:

- **Identity.** Declarations have stable syntax IDs (`sid:v1:`); call sites and control
  regions have per-document occurrence IDs (`occ:v2:`). SCIP symbols are bindings, never node
  IDs. The definitions are in
  [contract v1](docs/semantic-evidence/contract-v1.md#stable-identifiers) and Decisions
  [0003](docs/semantic-evidence/decisions/0003-per-document-occurrence-ids.md) and
  [0015](docs/semantic-evidence/decisions/0015-native-hash-based-identity.md).
- **Provenance is mandatory.** Every item reports its tier, producer and freshness. Trellis
  uses explicit evidence categories, not a numerical confidence.
- **A binding is not a runtime dispatch.** A resolved declaration does not prove which
  override or object executes. Only a semantic occurrence joined to a measured call site
  enriches that call; a general reference or a passed callback is not a call. See
  [Dispatch](docs/semantic-evidence/contract-v1.md#dispatch).
- **Sequences are static.** Source ranges give lexical order, not execution order. Sequence
  views show possible paths with their measured control structure and mark what is unknown.
  They are never runtime traces.
- **Name matches are labelled as such.** Incoming calls at the syntax tier
  ([Decision 0012](docs/semantic-evidence/decisions/0012-incoming-calls-syntax-tier.md)),
  class relationship candidates and HTTP endpoint matches are evidence, never proof.
- **Agents cannot create measured facts.** An agent can select, explain and propose. It
  cannot add an edge to the index.

Tables, columns and the `fkTo` and `mapsTo` relationships belong to the database sketch (§10).

## 6. Extraction and semantic enrichment

### 6.1 Native extraction

The native extractors cover JavaScript, TypeScript, Rust, Java and Python. Extraction is
bounded, treats repository content as untrusted, and never executes it: no package scripts,
build tools, imports or decorators run. The per-language limits are in
[known limitations](docs/known-limitations.md).

### 6.2 Semantic producers

Semantic evidence comes from SCIP artifacts written by pinned producers
([Decision 0017](docs/semantic-evidence/decisions/0017-conformance-corpus-storage-and-producers.md)
and its [amendments](docs/amendments/0017-conformance-corpus-storage-and-producers/)):

| Language | Producer |
| --- | --- |
| JavaScript, TypeScript | `scip-typescript` |
| Rust | `rust-analyzer` |
| Java | `scip-java` |
| Python | `pyrefly` |

Trellis accepts only the pinned versions; the [quickstart](docs/quickstart.md#5-add-semantic-evidence)
lists them and the install commands. A language with no imported producer stays syntax-only,
and its calls stay unresolved: Trellis does not guess targets. SCIP is a format, not a call
graph, and each producer's coverage differs; the join rules are in contract v1.

### 6.3 What runs, and under which approval

The rules are in
[local topology T09](docs/local-topology.md#t09--semantic-producer-orchestration-21). In
short:

- **Always automatic:** native capture, extraction and publication for a watched checkout,
  and the rejoin of already imported evidence to a new native revision
  ([native-first publication](docs/semantic-evidence/contract-v1.md#native-first-publication-and-older-basis-reads-620)).
  Neither runs a producer or any repository code.
- **Explicit:** a producer run. `trellis producer plan` shows what would run and prints a
  hash; `trellis producer run --plan-sha256` runs only that plan. The default trust profile,
  `restricted`, runs no repository code. `trusted` lets the producer run the repository's
  build logic, unsandboxed; `rust-analyzer` has only that profile. A run works in a private
  copy of the indexed files, except a trusted `scip-java` run, which builds in the checkout
  itself ([amendment #1528](docs/amendments/local-topology/1528-trusted-java-in-checkout.md)).
- **Explicit:** importing an artifact produced elsewhere (`trellis semantic import`,
  `trellis producer pickup`). A pickup re-imports its configured file when the file changes.
  It never runs a producer.
- **Opt-in and approved:**
  [automatic re-runs](docs/local-topology.md#automatic-producer-re-runs-660). They are off by
  default. A checkout turns them on per producer in `.trellis/producers.toml`, and that file
  alone starts nothing: a run also needs the approval record that only a manual run ending
  `imported` writes. A run starts after the published head has been quiet, and a newer head
  supersedes it.
- **Opt-in and approved:**
  [resident producer servers](docs/amendments/local-topology/1420-resident-producer-servers.md).
  With `resident = true`, an approved automatic run may keep a producer process and emit
  [delta batches](docs/amendments/contract-v1/1416-delta-batches.md) after an edit, with
  periodic full runs to reconcile. `scip-typescript`, `rust-analyzer` and `pyrefly` have a
  resident mode. `scip-typescript` emits deltas only when the compiled-in driver is qualified
  for the build's target, with the qualified TypeScript version (amendments
  [#1417](docs/amendments/0017-conformance-corpus-storage-and-producers/1417-delta-mode-pin.md)
  and [#1558](docs/amendments/0017-conformance-corpus-storage-and-producers/1558-delta-mode-per-target.md));
  on any other target its resident driver emits full results
  ([amendment #1575](docs/amendments/0017-conformance-corpus-storage-and-producers/1575-typescript-full-on-unqualified-targets.md)).
  `rust-analyzer` and `pyrefly` use their
  resident driver only when the released driver is qualified for the build's target
  (amendments [#1419](docs/amendments/0017-conformance-corpus-storage-and-producers/1419-rust-delta-mode-pin.md)
  and [#1508](docs/amendments/0017-conformance-corpus-storage-and-producers/1508-pyrefly-delta-mode-pin.md)).
- **Only on request:** installs. `trellis producer install <producer>` and
  `trellis model install` run when asked. Nothing is downloaded when Trellis starts, indexes
  or serves a request.

The watcher, the MCP server, the browser and daemon launch never start a producer outside
those approved automatic runs.

### 6.4 Freshness

Imported evidence describes the code as it was at import. After an edit, the evidence of a
changed file is stale and no longer applies; other evidence from the same producer is
possibly stale and is labelled so; evidence the daemon is still rejoining is catching up.
Answers never present older evidence as current. The rules are in
[contract v1, Basis and freshness](docs/semantic-evidence/contract-v1.md#basis-and-freshness)
and Decisions [0002](docs/semantic-evidence/decisions/0002-publication-rejoin.md) and
[0005](docs/semantic-evidence/decisions/0005-same-generation-producer-drift.md); the
[quickstart](docs/quickstart.md#7-read-the-results) shows how each surface reports them.

### 6.5 What the agent contributes

Agents choose useful scope, name groups, explain branches and propose architecture rules.
Their output stays separate from measured evidence: a rules proposal is a diff for human
review, never a change the server applies.

## 7. The index

### 7.1 Construction

1. **Capture.** The checkout worker walks the checkout with the established ignore rules,
   without following symlinks, and records source bytes and hashes. Watcher events are
   hints; periodic full reconciliation catches what they miss.
2. **Extract.** tree-sitter runs per file. The result is a pure function of the file bytes
   and the extraction context, so it is kept in a per-user fact cache keyed by content hash
   and shared by every checkout. A new or moved checkout parses only files the cache has
   never seen.
3. **Publish.** Graph rows, captured source, input inventory and the new revision commit in
   one transaction. Readers see the old revision or the new one.
4. **Catch up.** Semantic evidence for the new revision is published separately after the
   native commit. Until it is, unchanged documents keep their earlier evidence under an
   explicit label.

See [T05](docs/local-topology.md#t05--watch-capture-reassembly-and-publication) and contract
v1.

### 7.2 Maintenance

Daemon ownership, the request queue, the watcher, rebuild, revision retention and garbage
collection are specified in local topology
[T03](docs/local-topology.md#t03--use-locks-daemon-ownership-and-reads)–[T06](docs/local-topology.md#t06--rebuild-and-cleanup)
and [Decision 0006](docs/semantic-evidence/decisions/0006-revision-retention-and-index-gc.md).
Storage contention between Trellis's own processes is typed and retried, never a raw SQLite
error. The earlier per-checkout leader sketch is in
[spec history](docs/research/spec-history.md).

### 7.3 Storage

Trellis's own state is SQLite or plain files under fixed per-user cache and data directories,
outside every checkout: a derived index and a request queue per checkout, a shared fact cache, a
shared vector cache, and private producer state.
[T02](docs/local-topology.md#t02--locations-and-store-responsibilities) lists each one. The
schemas are internal; a schema change recreates derived state.

### 7.4 Prior art

| What | Why |
| --- | --- |
| [SCIP](https://scip-code.org/) | The semantic artifact format and its indexers |
| [codegraph](https://github.com/colbymchenry/codegraph) | tree-sitter to SQLite with a debounced watcher and content-hash reconciliation, served over MCP |
| [salsa](https://docs.rs/salsa) | Incremental memoized queries with cancellation |

Kythe and Glean are built for fleet-scale servers. LSIF is superseded by SCIP.

## 8. Agent integration

### 8.1 What ships

Agents reach Trellis through `trellis mcp`, a stdio MCP server that the agent client launches.
`trellis install` writes that configuration for the supported clients; the
[quickstart](docs/quickstart.md#4-connect-a-coding-agent-with-mcp) shows it by hand.

The default catalog, in `src/mcp/`, is:

- **Workspace and symbols:** `trellis_workspace_describe`, `trellis_find_symbols`,
  `trellis_search_symbols`, `trellis_declaration`.
- **Calls and references:** `trellis_outgoing_calls`, `trellis_incoming_calls`,
  `trellis_call_graph`, `trellis_references`, `trellis_endpoints`.
- **Architecture rules:** `trellis_rules_check`, `trellis_rules_explain`,
  `trellis_rules_diff`, `trellis_rules_for`, and the `trellis_propose_rules` prompt.
- **Viewer:** `trellis_show` asks the open viewers of a checkout to display a sequence, class
  or source line. It changes only what they display.

Use Trellis for navigation and evidence and the agent's own file reader to open paths and lines.
`trellis_declaration` can also return a bounded snapshot excerpt with `includeBody:true`.
Clients without file access can enable explicit cached range reads (`trellis_read_source`)
with `trellis mcp --tools all`.

Every tool reads one selected, validated snapshot and reports its basis, and each item
reports its tier and freshness. Results carry semantic evidence where it is fresh. No tool
indexes on request, runs repository code, starts a producer or writes to the checkout. The
server also offers usage skills and events to clients that support them, and
`trellis events pending` gives the same events to a prompt hook. The wire shapes, limits and
errors are in the [MCP contract](docs/mcp-readonly-pilot-contract.md) and its
[amendments](docs/amendments/mcp-readonly-pilot-contract/).

### 8.2 Authority

There are no agent grants, principals or budgets. stdio has no network surface. The boundary
is the OS user: any same-user process can launch the server or read the index, just as it can
read the source. Configuring the server for an agent approves disclosure of the indexed
checkout to that agent and its provider. The browser's bearer token is the browser's
credential and is never given to agents. A tool's `readOnlyHint` is not access control. A
hostile-agent threat model needs a separate OS account or sandbox, not a narrower catalog.

### 8.3 Sketches

ACP client sessions, embedded terminals and versioned diagram artifacts are sketches (§0).
Their accepted design constraints are in the
[terminal workbench contract](docs/terminal-workbench-contract.md). The proposal they came
from, including its Mimir and Herdr analysis, is the historical
[agent integration plan](docs/agent-integration-plan.md). The Herdr mod (§0) took the place
of that plan's Herdr adapter.

## 9. Rendering

The browser frame follows the [viewer shell contract](docs/viewer-shell.md). Diagrams has
Architecture, Treemap, Sequence, Classes and Deviations; Classes appears only for checkouts
with a language the class catalog supports. The [Files section](docs/files-view.md) shares
the checkout, session and cached-source owner, and may also show the uncommitted Git diff,
labelled as not indexed. Section switches never choose a file or start indexing. Each view
has its own contract: [Architecture](docs/architecture-view.md),
[Treemap](docs/treemap.md), [Sequence](docs/sequence-slice-contract.md) and
[Classes](docs/class-diagram-contract.md).

**Generate Mermaid from the revision-bound structure model and render it with a locally
served, exact-version-pinned Pele asset**
([Decision 0014](docs/semantic-evidence/decisions/0014-pele-structure-rendering.md)).
Mermaid is the rendered source and an export format; it does not define evidence.
Architecture, Treemap, Sequence and Classes are drawn this way. ERD, event, state and C4 views each need a measured
model and their own acceptance first.

| Concern | Rule |
| --- | --- |
| Projection | Each view projects its admitted DTO to Mermaid text. Do not infer calls, targets, dispatch, runtime traces, return values or control paths from what the renderer can draw. |
| Layout | Pele lays out each result. Positions are **not pinned** and may move after re-indexing; selection and source evidence stay revision-bound. |
| Source identity | Map rendered elements to the original measured symbol, call and control IDs and source ranges. Pele's own element IDs are renderer metadata, not Trellis IDs; pin and test its output, and fail closed when the mapping changes. |
| Read behavior | Keep click and keyboard navigation, deliberate collapse and expand, source-inspector detail, original guards and alternates, unknown and partial labels, and snapshot checks. A DTO shape the renderer cannot draw fails visibly; it never silently disappears. |
| Browser safety | App-owned options, local assets under the existing CSP, bounded Mermaid, SVG and work, text-only repository labels, `textContent` error display and DESIGN.md tokens. |

**Cap diagram size as a product rule.** Past roughly 150 boxes a class diagram is a poster.
Default to a seeded query with a depth limit and deliberate expansion. Limits and omissions
stay visible.

**Sequence fidelity.** Lifelines, messages, notes and control frames reflect the measured
sequence view, in call order. Unresolved and terminal calls are shown as such. Do not draw a
resolved target, an activation, a return arrow or a runtime order without supporting
evidence. Preserve every source-bearing guard, alternate, exit and source action.

## 10. Database and ERD (sketch)

Nothing in this section is built or scheduled.

**The differentiating feature is the `mapsTo` edge, not the ERD.** Standalone ERD tools are a
solved and crowded space. What few tools do well is join the data graph to the code graph:
click a table, see the entity class, the repository that queries it and the service that calls
the repository. Harvest the mapping from ORM metadata (JPA/Hibernate annotations, SQLAlchemy
models, Prisma schema, ActiveRecord, Ecto).

**Per-engine introspection, not an abstraction layer.** Each engine's catalog query is small,
and the engines disagree in ways no common interface survives.

**Infer undeclared foreign keys, and label them.** Many production schemas have no foreign-key
constraints. An inferred relationship is drawn dashed with inferred provenance. A
correct-looking ERD with silently guessed relationships is worse than no ERD.

**Credentials and the agent boundary.**

1. Drivers run in the daemon. The web app never sees a connection string.
2. Credentials live in the OS keychain, never in Trellis state and never in the repository.
3. **The agent gets the introspected schema, never a connection.**

If data sampling is wanted later, expose it as a narrow MCP tool (read-only transaction,
statement timeout, row cap, tables allowlisted per connection), off by default.

## 11. Later direction — Mermaid edits to agent change requests (not scheduled)

Phase 1 structure views are **read-only**. If authoring is scheduled later,
users may edit the generated Mermaid text directly or through GUI controls that
edit that text. The edited diagram is a proposal, not measured evidence or a
request for Trellis to write source files. Do not generate code from the picture.

1. Parse the original revision-bound Mermaid and the user's edited Mermaid into
   structural models and compare their *structure*, not whitespace, statement
   position or layout. For example: `addMethod(Invoice, applyDiscount(Money) -> Money)`,
   `extractInterface(PaymentGateway, [authorize, capture])`, or
   `addColumn(invoice, discount_cents, bigint not null default 0)`.
2. Anchor existing elements to stable indexed symbol/call identities and their
   current source evidence. Treat new elements and uncertain matches explicitly;
   reject stale bases or ambiguous structural changes instead of guessing intent.
   Define a bounded, typed change-request vocabulary per diagram type when that
   type's authoring phase is scheduled. An edit remains user-proposed intent.
3. Preview the structured request and require explicit approval before handing it
   to an agent through an accepted agent path. The agent edits the repository;
   Trellis does not. Use LSP refactoring only when the chosen server supports it
   and its document/configuration basis is valid. Never silently run a provider.
4. Re-index after the agent's edits. Compare the new measured model with the
   user's proposed structure; report applied, partially applied and diverged
   changes, retaining source and revision evidence for each.

Never regenerate a file wholesale or introduce protected regions or generated-code
markers. This direction does not ship GUI editing, a structural diff protocol or
an agent handoff in Phase 1. Phases 2–3 require their own product criteria and
permission review before implementation.

## 12. Build order

The earlier build order named seven slices, A to G. This is where each stands:

| Slice | State |
| --- | --- |
| A. Per-checkout read-only MCP | Built (§8) |
| B. Bounded snapshot text search | Sketch (§0) |
| C. Versioned diagram artifacts | Sketch (§0) |
| D. Workbench terminals | Sketch (§0) |
| E. ACP client integration | Sketch (§0) |
| F. Herdr integration and multi-project UI | The Herdr mod is built (§0). A terminal attach and the adapter the slice described are not. |
| G. Multi-language semantic import | Built (§6) |

The semantic-index program that sequenced slices A and G
([#8](https://github.com/SquashMerge/trellis/issues/8)) is closed. Current sequencing is in
the [GitHub milestones](https://github.com/SquashMerge/trellis/milestones), not in this file.

## 13. Risks

**Readability is the product risk, not extraction.** Most UML-from-code tools could extract a
class diagram; they failed because the diagram was unreadable. Default to little detail and
deliberate expansion.

**Degraded evidence must be loud.** Show the evidence tier per language, and the basis and
freshness of semantic evidence, on every surface. With real-time native refresh, semantic
evidence lags edits by design, and every result must say so.

**Many live checkouts.** Agents work in several worktrees at once. Index cost must scale with
what each checkout changed, processes must end with their clients, and storage must be
reclaimed when checkouts disappear.

**Producer coverage varies.** A pinned producer is validated against the language, position
encoding, ranges, roles and relationships its adapter needs. Do not infer maturity or runtime
resolution from the SCIP format or a producer's name.

**Protocols vary.** Pin and negotiate the MCP versions and capabilities each client really
supports.

The questions this section used to list as open are settled: Trellis is a released product
for five languages; an index covers one checkout, with apps and their HTTP endpoints modelled
inside it; and Trellis runs locally, for one user, with what an agent's provider sees decided
by configuring the MCP server for that agent (§8.2).
