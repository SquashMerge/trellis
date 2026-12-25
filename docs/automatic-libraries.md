# Automatic library catalog (Rust)

Trellis automatically discovers local Rust/Cargo dependencies and standard-library sources for the selected checkout and indexes their declarations in memory. It never downloads crates, runs `cargo`, executes build scripts or proc macros, or modifies repository files.

The shared catalog API is ecosystem-neutral, but discovery currently supports **Rust/Cargo on Unix only** (not Maven, Gradle, npm, pip, or Windows).

## Open library definitions in the web app

There is no top-level Libraries tab (removed by owner decision #450). Library declarations open in context:

1. Select an Architecture reference into an external Cargo package, or select an external call in the Sequence **Inspector** whose SCIP symbol names a catalogued package.
2. Choose **Open in library**. The action appears once the background catalog build finishes and covers that package.
3. The source dock opens its **Library** tab showing indexed definitions for that package. Filter and select a definition to read its hash-checked source (at most **600 lines** per window, with **Previous**/**Next** paging).

The catalog builds in the background at daemon startup and after explicit re-indexing; use **⋯ → Refresh** in the web app header to re-read status.

**Fluent Rust chain grouping:** in Sequence diagrams, fluent method chains can collapse to a single arrow for the first measured call with a collapsed-count label, or expand back to every measured step via **Show all steps**. Collapsed chains never reassign later calls to the first receiver, and candidate type lanes remain terminal.

## Boundaries and what the catalog does not prove

- **Separate from workspace evidence:** library declarations are read-only reference candidates. Third-party symbols cannot seed workspace Sequence or Class diagrams, and library implementations are never expanded.
- **Syntax-only scan:** Rust `cfg`, re-exports, traits, receiver inference, and dispatch are not resolved by this catalog. Local registry entries are name/version source candidates, not checksum-verified package origins.
- **Unresolved layouts stay visible:** workspace inheritance, custom source replacements, unsupported git sources, outside-workspace path dependencies, custom library roots, and generated code are reported as missing, blocked, ambiguous, or partial rather than guessed.
- **In-memory only:** snapshots rebuild on daemon startup (no disk cache or library file watcher). Re-index after changing manifests or toolchains.
- The legacy manual `--rust-source-root` browser UI was removed (#450), though its backend endpoints remain ([External Rust source contract](external-rust-source-contract.md)).

## Trusted toolchain options (`trellis serve`)

- **Cargo cache:** `--cargo-home PATH`, else `CARGO_HOME`, else `~/.cargo`.
- **Rust standard library:** `--rust-library PATH`, else `RUST_SRC_PATH`.
- **Optional sysroot probe:** `--trusted-rustc /absolute/path/to/rustc` runs only `rustc --print sysroot` once at startup outside the workspace with a cleared environment, a 3-second timeout, and bounded output. Never pass a repository-supplied wrapper; missing standard-library sources are never downloaded.

## HTTP API and resource limits

All endpoints require loopback bearer auth and Host/Origin checks, enforce revision guards, retain directory handles against pathname replacement, and never follow symlinks below source roots:

- `GET /api/dependencies` — catalog state, package availability, counts, and warnings.
- `GET /api/dependencies/symbols?catalogId=…&packageId=…&q=…` — paged declarations.
- `GET /api/dependencies/source?catalogId=…&sourceRef=…` — hash-checked source read (600 lines per window).
- `POST /api/dependencies/refresh` (`{}`) — rebuilds the local library catalog without re-indexing the workspace.

**Resource limits** (exceeding any limit produces an explicit partial status):

| Scope | Limit |
| --- | --- |
| Single file | 2 MiB |
| Catalog total | 2,000 files, 64 MiB source, 50,000 declaration records, 64 MiB declaration text |
| Single package | 500 files, 16 MiB source, 2,500 declaration records |
| Concurrency | One catalog builder per daemon; refreshes coalesce and cancel superseded builds |

Parsing is byte-bounded, without a hard per-file tree-sitter wall-clock deadline.
