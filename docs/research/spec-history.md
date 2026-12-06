# Historical sections of `SPEC.md`

> **Historical. Do not implement from this file.** These sections were moved out of
> [`SPEC.md`](../../SPEC.md) unchanged (#1555), except that their links now resolve from
> this directory. They record the September and October 2026 checkpoints: the selection
> experiment, the first Rust daemon slice, the per-checkout leader maintenance sketch and an
> illustrative schema. None of them describes the current daemon, stores or schemas. The
> current overview is `SPEC.md`; the behavior contracts are the
> [local topology](../local-topology.md) and
> [semantic evidence contract v1](../semantic-evidence/contract-v1.md). The full earlier
> spec is in Git history (commit `5edebd32`).

## Validation notes from the status header

**Validation:** The first extraction/storage spike is recorded in
[docs/research/EXTRACTION-RESULTS.md](EXTRACTION-RESULTS.md). It validates a bounded JavaScript
pipeline, not M4 product usefulness or Java indexing. A subsequent
[view-selection smoke test](selection/SMOKE-RESULTS.md) exercised
deterministic filtering, Jev and Claude through ACP. One easy question validated
the integrations, not selector quality. A subsequent
[three-question exploratory comparison](selection/HARD-RESULTS.md) found
matching main selections on two questions and a pruning/completeness tradeoff on the
third. These are call-selection sketches, not validated sequence diagrams; the broader
evaluation is still pending.

## From §0: accepted direction and first daemon slice

### View planning after the selection experiment

Jev is the default **candidate** for fast bounded relevance selection. The exploratory
results suggest comparable usefulness to Opus for these questions, not general model
equivalence or a validated cost ratio. ACP frames the user's intent, seed, scope and
display constraints; Jev selects the first-pass presentation; deterministic code checks
IDs, measured relationships and limits. ACP review is selective (complex questions,
uncertain boundaries or explicit requests), not mandatory on each interaction.

**Evidence needed to understand code is not the same as detail that belongs on screen.**
Prefer immediate interactions. Do not expand helpers merely because they are relevant.
Question-specific deeper steps can be presented within an expandable conceptual step,
with source-backed evidence rather than a box for every implementation function. Neither
fixed traversal depth nor maximum completeness is the product's selection rule.

Keep the measured graph separate from relevance labels, display grouping and human
overrides. An agent cannot create a measured call or convert a callback reference into
execution. Views produced by the current source-order model must be called **static
call views**, not sequence diagrams. True sequence rendering remains gated on evaluation
semantics, branches, ownership and dynamic boundaries.

### Retired question-to-view slice

The Tools-only question preview, Jev/ACP answers, saved views and annotations were
retired by the owner ruling (2026-10-24, [#305](https://github.com/SquashMerge/trellis/issues/305)).
Existing record and provider-ledger files are ignored, not read or deleted. The
selection experiments above remain historical evidence, not a supported runtime.
CLI query/search, MCP tools and shared source navigation remain available.

### First Rust implementation

Build one vertical slice before the Tauri shell or provider integrations:

1. A CLI indexes a configured JavaScript workspace using native tree-sitter. Optional
   imported SCIP supplies identities and callee resolution, only with a matching paired
   source-hash manifest. No indexer subprocess or repository script runs implicitly.
2. A rebuildable SQLite `cache.db` contains source snapshots, symbols, measured call
   sites, control regions, diagnostics and revision metadata. A full rebuild publishes
   in one transaction. Readers see either the old revision or the new one; cancellation,
   validation failure and revision conflicts leave the old revision intact.
3. The first slice included saved views and annotations in `workspace.db`; these
   were retired by the owner ruling (2026-10-24, #305). Existing files stay ignored.
4. A loopback-only HTTP API serves status, bounded graph queries and cached source. Explicit refresh runs as one cancellable background job.
   CPU and SQLite work must not block the async request executor. Source lookups may pin
   an expected revision; mismatches return conflicts rather than wrong source spans.
5. A small browser inspection client exercises this API. It is an integration harness,
   not a production structure renderer or a successful sequence-diagram usefulness test.

Default state lives outside the indexed repository. Scanning respects ignores, excludes
build/dependency/state directories and does not follow symlinks. The service has no
arbitrary filesystem endpoint, shell execution, provider credentials or paid inference.
A private bearer token, Host checks and same-origin enforcement protect even a loopback
service from web-origin requests and DNS rebinding. Each database has an explicit schema
version; unknown future versions must fail closed without resetting user data.

**Acceptance:** deterministic normalized graph for identical inputs; Unicode source
ranges; call/reference and callback separation; stale semantic invalidation; bounded,
cycle-safe queries; snapshot-consistent reads; rollback and cancellation; durable orphan
handling across cache rebuild; path/origin/auth rejection; and a real fixture-to-browser
smoke test. Record measured results rather than declaring the broader product milestones
complete. Explicit full refresh comes first; watching, dependency-aware invalidation,
Java extraction, semantic-index generation, ACP/Jev adapters, PTY, Tauri and real sequence
rendering remain later work.

The implementation contract and reproducible commands live in
[docs/daemon-v1.md](../daemon-v1.md). The first-pass result is recorded in
[docs/daemon-validation.md](../daemon-validation.md): native extraction, storage,
API and inspector checks passed. The product-level diagram and provider gates remain open.

## §7.2 Maintenance — superseded historical sketch

The bullets below retain the **historical Stage 1 maintenance sketch**, not the current process
or read-admission contract. Its per-checkout leader, follower/takeover, retention and cleanup details
are superseded by the normative [local topology T03](../local-topology.md#t03--use-locks-daemon-ownership-and-reads),
[T04](../local-topology.md#t04--one-native-queue-and-explicit-requests) and
[T05](../local-topology.md#t05--watch-capture-reassembly-and-publication): the per-user daemon
is the sole index/queue writer, and one checkout worker owns watcher, publication and FIFO work
for each active checkout. Future semantic re-resolution and freshness still need their
own implementation; automatic producer scheduling stays off.

- **Leader.** An OS file lock picks one process per checkout. It alone writes native rows, running
  watcher batches, reconciles and explicit requests one at a time from a single ordered queue. On
  taking the lock it reconciles against the files; apart from a brief documented takeover window,
  which serves only the previous leader's last reconciled revision, evidence is served only once the
  current leader has done so. It re-checks that the root path still names the same directory before every
  reconcile and publish. Other processes queue explicit requests in a small database that survives
  index rebuilds; if there is no leader, the requester becomes one.
- **Watcher.** FSEvents / inotify through the `notify` crate, debounced, re-extracting changed files
  (or taking them from the fact cache) and publishing one short transaction per batch. Overflow, lost
  events, watch-limit exhaustion, bulk changes and system wake trigger a full stat reconcile; a slow
  periodic reconcile catches silently lost events. A branch switch is just a bulk change.
- **Re-resolution.** Bindings record the names they looked up, including lookups that found nothing,
  and the scopes they traversed (enclosing classes and modules, supertypes, imports, re-export
  sources). A publish diffs each changed file's old and new declarations and re-resolves bindings that
  recorded any name whose declaration was added, removed or changed in anything a lookup can see. Stable IDs
  mean a body-only edit re-resolves nothing. Above a threshold, re-resolve everything.
- **Cancellation over speed.** Every pass must abort cleanly mid-flight; the user will
  switch branches while indexing.
- **Atomic revisions, not timestamps.** Each publish is one SQLite transaction and advances the
  revision. Readers pin a WAL read transaction. Only the current graph is retained.
- **Semantic evidence.** Producers run only through the explicit owner workflow. Imported facts are
  overlays that apply only while their document's content hash matches. An artifact whose manifest
  does not match the current source set at import is possibly stale from the start; afterwards,
  freshness is computed at read time against the last surface or configuration change in its source
  set or any source set it depends on.
- **Cache discipline.** Any schema, extractor or integrity mismatch means rebuild, inside the existing
  file with a new generation; the file is deleted and recreated only when SQLite can no longer open or
  rebuild it, and only while no process holds it open. Nothing in the index is migrated or repaired.
- **Cleanup.** Automatic for derived state: indexes for vanished or long-unused paths (only when no
  process has them open) and fact-cache entries beyond a size cap are deleted by the leader at most
  daily. Durable records are created only on first write and never deleted automatically; orphaned
  ones are reported, and `trellis forget` deletes one explicitly. Ledgers are never touched.

## Appendix A — illustrative schema (not finalized)

### Index (historical illustrative SQL, not the current `index.db` schema) — derived, deletable

```sql
CREATE TABLE files (
  path       TEXT PRIMARY KEY,
  lang       TEXT NOT NULL,
  hash       BLOB NOT NULL,              -- blake3 of contents
  size       INTEGER NOT NULL,
  mtime_ms   INTEGER NOT NULL,
  index_rev  INTEGER NOT NULL
) WITHOUT ROWID;

CREATE TABLE nodes (
  id          TEXT PRIMARY KEY,          -- stable syntax ID; SCIP symbols live in a binding table
  kind        TEXT NOT NULL,             -- class|interface|method|field|table|column
  name        TEXT NOT NULL,
  container   TEXT,                      -- parent node id
  path        TEXT REFERENCES files(path),
  range_start INTEGER,
  range_end   INTEGER,
  signature   TEXT,
  source      TEXT NOT NULL,             -- treesitter|scip|lsp|agent|human
  confidence  REAL NOT NULL DEFAULT 1.0,
  index_rev   INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX nodes_container ON nodes(container);
CREATE INDEX nodes_path      ON nodes(path);

CREATE TABLE edges (
  src         TEXT NOT NULL,
  dst         TEXT NOT NULL,
  kind        TEXT NOT NULL,             -- extends|implements|contains|hasField|calls|references|fkTo
  ordinal     INTEGER NOT NULL DEFAULT 0,
  control     TEXT,                      -- JSON: {"in":"if","depth":1}
  path        TEXT,
  range_start INTEGER,
  source      TEXT NOT NULL,
  confidence  REAL NOT NULL DEFAULT 1.0,
  index_rev   INTEGER NOT NULL,
  PRIMARY KEY (src, dst, kind, ordinal)
) WITHOUT ROWID;
CREATE INDEX edges_dst  ON edges(dst, kind);
CREATE INDEX edges_path ON edges(path);

-- which files each resolved edge depended on, for invalidation
CREATE TABLE edge_deps (
  src TEXT NOT NULL, dst TEXT NOT NULL, kind TEXT NOT NULL, ordinal INTEGER NOT NULL,
  dep_path TEXT NOT NULL
);
CREATE INDEX edge_deps_path ON edge_deps(dep_path);

CREATE VIRTUAL TABLE symbols_fts USING fts5(id UNINDEXED, name, container);

CREATE TABLE index_state (k TEXT PRIMARY KEY, v TEXT);
-- keys: head_sha, index_rev, tier:<lang>, scip_indexed_at:<lang>
```

### `workspace.db` — durable, never truncated

```sql
CREATE TABLE views (
  id TEXT PRIMARY KEY, kind TEXT NOT NULL, title TEXT,
  query_json TEXT NOT NULL, created_at INTEGER, updated_at INTEGER
);

CREATE TABLE view_pins (
  view_id TEXT NOT NULL, node_id TEXT NOT NULL,
  x REAL, y REAL, hidden INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (view_id, node_id)
);

CREATE TABLE annotations (
  id TEXT PRIMARY KEY, node_id TEXT, edge_key TEXT,
  body TEXT NOT NULL, author TEXT, created_at INTEGER
);

CREATE TABLE inferred_edges (
  src TEXT NOT NULL, dst TEXT NOT NULL, kind TEXT NOT NULL,
  rationale TEXT, source TEXT NOT NULL, confidence REAL,
  accepted INTEGER NOT NULL DEFAULT 0, created_at INTEGER,
  PRIMARY KEY (src, dst, kind)
);

CREATE TABLE mappings (              -- code <-> database
  node_id TEXT NOT NULL, table_name TEXT NOT NULL, column_name TEXT,
  connection_id TEXT NOT NULL, source TEXT NOT NULL,
  PRIMARY KEY (node_id, table_name, column_name)
);

CREATE TABLE connections (
  id TEXT PRIMARY KEY, name TEXT, engine TEXT NOT NULL,
  keychain_ref TEXT NOT NULL        -- never the secret itself
);

CREATE TABLE sessions (              -- ACP
  id TEXT PRIMARY KEY, harness TEXT NOT NULL, acp_session_id TEXT,
  cwd TEXT NOT NULL, protocol_version INTEGER, model_rev INTEGER,
  created_at INTEGER
);
```
