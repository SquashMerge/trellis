# Local semantic-search model and vector cache

`trellis_search` combines lexical ranking with optional local embeddings from `voyageai/voyage-4-nano`. Weights are never bundled and never downloaded implicitly. Without an installed model, lexical symbol search keeps working.

## Quick setup

1. Install the pinned model once per machine (requires network access on first install):
   ```sh
   trellis model install
   trellis model list
   ```
2. Restart any running daemon so it loads the model (configuration is captured only at daemon startup):
   ```sh
   trellis daemon stop
   trellis status --workspace /absolute/path/to/checkout
   ```

Defaults work with no configuration file and no environment variables, including for Claude Desktop. Official ARM64 macOS releases include Metal acceleration with automatic CPU fallback; Linux releases and ordinary `cargo build` / `cargo install` source builds are CPU-only. For a Metal-enabled macOS source install, run `cargo install --path . --locked --features metal` (see [Release builds](releases.md)).

## Install, list, and remove the model

Only `trellis model install` fetches model files; search, startup, status, and listing never download anything. No separate Hugging Face CLI is needed.

- **Supported pin:** `voyageai/voyage-4-nano` at revision `5fb34e870f49f19e79c94d5e118f5ee730133279` (only this exact pin is supported for install and loading).
- **Explicit pin form:**
  ```sh
  trellis model install voyageai/voyage-4-nano --revision 5fb34e870f49f19e79c94d5e118f5ee730133279
  ```
- **Verification and atomic publish:** downloads the 9 files below, enforces each file's pinned byte cap while streaming, verifies exact size and SHA-256 against [`src/search_embed/mod.rs`](../src/search_embed/mod.rs), and publishes the snapshot atomically. Connection timeout is **15 seconds**, and header/body stall timeout is **30 seconds** without progress (no total transfer deadline while making progress). Timed-out downloads return a typed `TimedOut` I/O error and remove the incomplete stage.

```text
1_Pooling/config.json
config.json
config_sentence_transformers.json
model.safetensors
modeling_qwen3_bidirectional.py
modules.json
sentence_bert_config.json
tokenizer.json
tokenizer_config.json
```

`modeling_qwen3_bidirectional.py` identifies the reproduced architecture and is **never executed**.

- **Existing snapshots:** a valid existing snapshot is verified without downloading. An incomplete or invalid snapshot is refused without overwriting or repairing it; remove it explicitly first:
  ```sh
  trellis model remove voyageai/voyage-4-nano --revision 5fb34e870f49f19e79c94d5e118f5ee730133279
  trellis model install
  ```
- **Remove rules:** requires both model name and `--revision`; works for the current pin or older managed revisions; does not edit config or unload weights from a running daemon.
- **JSON output:**
  - `model install` prints `verified`, `alreadyInstalled`, `restartRequired`, and `restartCommand: "trellis daemon stop"`.
  - `model remove` prints `removed`, `restartRequired`, and `restartCommand`.
  - `model list` prints `configuration`, `installed`, and `appliesTo: "next_daemon_start"`. It never writes state, fetches files, loads weights, or contacts a daemon. Each entry reports `filesPresent` (`null` for older revisions) and `verified: false` — file presence is **not** hash verification or loadability.

## Shared model directory and optional `config.toml`

Snapshots are shared user-wide across checkouts at `<modelsDir>/voyageai/voyage-4-nano/5fb34e870f49f19e79c94d5e118f5ee730133279`:

- **macOS default `modelsDir`:** `~/Library/Application Support/dev.squashmerge.trellis/models`
- **Linux default `modelsDir`:** `$XDG_DATA_HOME/trellis/models` (or `~/.local/share/trellis/models` when unset)

Optional overrides live at the **literal** path `~/.config/trellis/config.toml` (including on macOS; XDG config overrides are not used). Trellis never writes this file automatically:

```toml
models_dir = "/absolute/path/to/shared/models"
backend = "auto"

[model]
name = "voyageai/voyage-4-nano"
revision = "5fb34e870f49f19e79c94d5e118f5ee730133279"
```

- All root fields are optional. If `[model]` is present, both `name` and `revision` are required and must match the reviewed pin.
- `models_dir` must be an absolute path (`~` and environment variables are not expanded).
- `backend` accepts `"auto"`, `"cpu"`, or `"metal"`. Explicit `"metal"` never silently falls back to CPU.
- Invalid TOML, unknown fields, unsupported selections, invalid paths/backends, or unreadable files fail startup clearly and never silently fall back (even if a development env override is set).

**Development/test environment overrides:** `TRELLIS_SEARCH_MODEL` (absolute snapshot path, or empty string to disable the model) and `TRELLIS_SEARCH_BACKEND` (`auto`, `cpu`, `metal`) override `config.toml` field-wise, which overrides defaults. Invalid backend settings or an unavailable explicit Metal backend fail direct daemon startup with a typed configuration/embedding error (auto-start clients surface this as `daemon_unavailable`).

## Configuration and daemon restart

Configuration is daemon-wide and captured **once at daemon startup**. The first CLI or MCP command that auto-starts the daemon supplies any environment overrides; later callers, `model install`/`remove`, config edits, or executable replacements do not reconfigure a running daemon.

To apply changes:

1. Close active MCP and CLI clients so they do not auto-start a daemon during shutdown. (Ctrl-C on `trellis serve` stops only that client, not the daemon.)
2. Run `trellis daemon stop`. It stops the per-user daemon across all checkouts, and closes its browser and client connections, after accepted indexing/import work finishes (can take over a minute; no completion read timeout). Succeeds without starting a daemon if none is running.
3. Run `trellis status --workspace /absolute/path/to/checkout` (without unintended dev env overrides), then reconnect MCP clients and restart `trellis serve`.

Do not delete the socket or lock file to restart the daemon. After restart, model loading and vector coverage run asynchronously; `building` or `partial` state is not a missing model, and lexical results stay available.

## Daemon allocator mode (macOS)

`~/.config/trellis/config.toml` can opt the daemon into macOS's space-efficient system allocator (off by default, ignored on other platforms, applies on next daemon start):

```toml
[daemon]
malloc_space_efficient = true
```

When enabled, CLI/MCP launchers start the daemon with `MallocSpaceEfficient=1`, and a direct `trellis daemon` re-execs itself once with the variable set. For a one-off run, use `MallocSpaceEfficient=1 trellis daemon`. Producers are unaffected (they run with a cleared environment).

In this mode the allocator returns freed pages to macOS promptly, trading speed for lower memory. Measured on Apple M5 Pro / macOS 27.2 (0.2.2 re-measure harness, v0.2.3, #1397; medians, n=3 unless noted):

| Measurement | default | space-efficient |
| --- | --- | --- |
| Idle footprint after first index: small / medium / large synthetic cohort | 70 / 902 / 4,663 MB | 36 / 443 / 2,672 MB |
| Idle footprint after first index: Trellis / 441-file Rust checkout | 861 / 328 MB | 288 / 78 MB |
| Peak footprint during first index: medium / large / Trellis | 1,824 / 6,668 / 1,644 MB | 1,113 / 5,812 / 806 MB |
| First index time: medium / large / Trellis | 12.2 / 52 / 8.7 s | 13.7 / 63 / 10.9 s |
| Semantic Trellis: idle after start-up / after five edits (n=2 space-efficient) | 1,185 / 1,149 MB | 568 / 492 MB |
| Semantic Trellis: incremental Architecture build per edit (n=2) | 1,927 ms | 2,056 ms |
| Semantic Trellis: edit to settled (n=2) | 2.83 s | 3.12 s |
| Semantic Trellis: all MCP reads in one pass (n=2) | 11.4 s | 13.0 s (+14%) |
| Native-only Trellis: idle after five edits | 986 MB | 335 MB |
| Native-only Trellis: incremental Architecture build per edit | 1,958 ms | 2,119 ms |
| Native-only Trellis: edit to settled | 1.30 s | 1.43 s |

Idle memory drops by half to three quarters, while first index takes 12–25% longer, MCP reads 14–16% longer, and incremental Architecture builds 7–8% longer. Turn it on when idle memory matters more than that time, for example with several checkouts open.

## Compressed Architecture documents

The Architecture owner keeps native documents from its last build so incremental edits read only changed files (#1315). On large checkouts, `[daemon]` can deflate those kept documents (off by default, applies on next daemon start):

```toml
[daemon]
compress_kept_documents = true
```

Results are identical; unchanged documents stay compressed across builds. Pair it with `malloc_space_efficient` on macOS: on the default allocator, freed pages remain with the process, so on the medium cohort the idle footprint falls only after the next edits. Measured on Apple M5 Pro / macOS 27.2 (#1430; medians, n=3):

| Measurement | off | on | off, space-efficient | on, space-efficient |
| --- | --- | --- | --- | --- |
| Medium: idle in use after first index | 716 MiB | 192 MiB | 716 MiB | 192 MiB |
| Medium: idle footprint after first index | 909 MB | 916 MB | 437 MB | 100 MB |
| Medium: footprint after three edits | 1,108 MB | 608 MB | — | — |
| Large: idle in use after first index | 3,317 MiB | 922 MiB | 3,317 MiB | 922 MiB |
| Large: idle footprint after first index | 4,650 MB | 1,381 MB | 2,800 MB | 879 MB |
| Large: footprint after three edits | 5,902 MB | 4,005 MB | 2,876 MB | 881 MB |
| Large: footprint peak, first build | 6,603 MB | 6,618 MB | 5,868 MB | 5,864 MB |
| Large: RSS peak, first build | 7.97 GiB | 8.17 GiB | 8.01 GiB | 8.25 GiB |
| Medium: kept documents read per edit | 22 ms | 130 ms | — | — |
| Large: kept documents read per edit | 141 ms | 762 ms | 168 ms | 1,023 ms |
| Large: Architecture build per edit | 9.5 s | 9.9 s | 9.7 s | 10.8 s |
| Large: edit to settled | 2.09 s | 2.31 s | 2.33 s | 2.77 s |

Decoding kept documents adds ~0.1 s per edit on medium and ~0.6 s (~0.4 s total build) on large, and increases first-build RSS peak by ~0.2 GiB. Turn it on for large checkouts when idle memory matters more than that time.

## Diagnostics, availability, and resident matrices

`trellis status`, `trellis_explore` (`workspace` `declaration`), and browser diagnostics expose `searchIndex: {backend, unavailableReason, configuration}`. Status and workspace `declaration` also report `state`, `declarations`, and `embedded` (or `state: "building"`, `embedded: null`, and `cacheDiagnostic` if the vector cache is unreadable or busy while building).

`trellis_explore` has `configuration` only with `detail: "full"`. It records `configFile`, `modelsDir`, `modelName`, `modelRevision`, `modelPath` (where startup looked, even when files were missing), requested `backend`, and `sources` (`default`, `config_file`, or `environment`) for `modelsDir`, `model`, and `backend`. Top-level `backend` is the selected backend (separate from model availability).

**`searchIndex.unavailableReason` values:**

| Reason | Meaning |
| --- | --- |
| `model_not_configured` | Required managed files were missing at startup, or `TRELLIS_SEARCH_MODEL` was explicitly empty. Lexical search stays active. |
| `model_load_failed` | Selected snapshot failed verification or load (including missing files at a nonempty `TRELLIS_SEARCH_MODEL` path, or hash/content mismatch). |
| `matrix_not_resident` | No resident matrix for the admitted head and no build running (memory cap, eviction not yet rearmed, or head race; #942). |
| `vector_budget_exceeded` | Query-only (`trellis_search`): query vector step hit the 3,000 ms budget; returned lexical results. |
| `model_not_ready` | Query-only (`trellis_search`): model was busy loading or inference failed for that query; returned lexical results. |
| `null` | State is not `unavailable`. **Does not prove vector readiness.** |

Neither `filesPresent`, a configured pin, nor a `null` reason proves a query can use vectors.

**Resident model and matrix policy** ([Decision 0018](semantic-evidence/decisions/0018-semantic-symbol-retrieval.md#model-identity-and-runtime), #358, #942):

- **Idle expiry:** verified model weights expire after **600 seconds** without query or fill work; each checkout's resident int8 matrix expires **600 seconds** after its last query use or publication (background fill, `status`, and workspace `declaration` do not reset query LRU/idle timers, though `status` and workspace `declaration` rearm evicted heads to report consistent `building` state).
- **Startup pre-warming:** low-priority background work pre-warms at most **4** checkouts opened within the last **7 days** (most recent first, root-key tie-breaker) using existing index metadata read-only; never delays socket acceptance and stops rather than evicting another startup checkout.
- **2 GiB matrix allocation cap:** aggregate resident matrix allocation (including in-progress builds, replacements, and staging buffers, excluding model weights) is capped at **2 GiB** with LRU eviction. It is an estimate made before allocation, not an exact process-memory cap. A head that cannot fit alone stays lexical-only. Queries never wait for a matrix build or stream-score uncached vectors.
- **Query bounds:** **3,000 ms** vector budget and **5,000 ms** call deadline; cancellation or budget fallback does not stop an independent background build (query inference is never detached). Scoring uses NEON/SIMD with scalar fallback on stored-norm dot products (`sqlite-vec` is not used).
- **Cached counts:** measured embedded counts are reused until the admitted head, cache epoch, or a vector-cache write changes (#806).

## Vector cache

The daemon owns one machine-wide derived cache `<cache>/vectors.db` shared across checkouts:

- **Keys and format:** keyed by `(modelId, exact card-text hash)`; signed int8 vectors of at most **1,024** dimensions.
- **Size cap:** default **1 GiB** LRU budget on the database file itself (not vector payload alone). Reads never write cache or age metadata.
- **Fault handling:** invalid rows are cache misses. Database corruption, schema mismatch, or I/O failures surface as typed `store_unavailable` (never silent lexical fallback or partial results); contention stays typed `storage_busy`. On open, the daemon recreates a corrupt or incompatible disposable cache (never migrates old formats; I/O errors do not authorize discarding it).
- **GC reporting:** `trellis gc --report` reports vector cache bytes and entry count without creating a database or touching LRU/age metadata.
- The **900-second (15-minute)** superseded-revision retention grace is independent of the 600-second model/matrix idle timers; see [Local topology T06](local-topology.md#t06--rebuild-and-cleanup).
