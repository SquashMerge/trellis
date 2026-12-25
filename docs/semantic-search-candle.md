# Candle model parity (#211, slice 1)

How to verify Trellis's Rust/Candle `voyage-4-nano` runtime against the saved Python reference vectors. Re-run full CPU and Metal parity whenever the model pin, Candle version, or embedding code changes (not on every release; see [releases.md](releases.md)).

Trellis never bundles weights. For end-user model installation and daemon search configuration, see [Local semantic-search cache](semantic-search-local-cache.md). For the reference corpus manifest and rebuild steps, see [semantic-search-eval/README.md](semantic-search-eval/README.md#parity-reference-corpus).

## When to run and how to pass (owner-ratified regression rule)

The [owner ruling on #211](https://github.com/SquashMerge/trellis/issues/211#issuecomment-6405701173) and [#337](https://github.com/SquashMerge/trellis/pull/337#issuecomment-6405701393) accepts production card form **`c`** under three mandatory conditions:

1. **Every** card vector (`6,722` cards) has cosine similarity **≥ 0.999** against the saved reference (an average does not satisfy this rule).
2. **Recall@10 and MRR do not regress** on the full `50`-query #214 evaluation set, comparing candidate documents and queries against saved reference documents and queries using full-`2048` float vectors.
3. **Both CPU and Metal pass**, recorded separately. Metal parity must run on a real Metal device and fail if Metal is unavailable; CPU fallback cannot satisfy Metal parity.

Earlier `0.07`/`0.08` thresholds are superseded. Forms `a` and `b`, Recall@5, query cosine, subgroup metrics, and cross-arms are diagnostics only, not acceptance gates.

### Commands

1. **Generate candidate vectors** for form `c` and `queries` on **both `cpu` and `metal`** using `examples/semantic_search_parity.rs` (reads JSONL `{ "id", "kind": "document" | "query", "text" }` and writes `{ "id", "vector" }` in saved order without modifying reference arrays; optional `--document-batch-shape serial|bucketed`, default `serial`):

```sh
cargo run --locked --release --features test-support,metal \
  --example semantic_search_parity -- \
  --model-dir /absolute/private/model-directory --backend metal \
  --input /absolute/parity-inputs/c.jsonl --output /absolute/candidate/c.jsonl
```

Prepare inputs directly from current `results/cards.jsonl` and `eval/queries.json` in exact saved order, and compare against current `results/emb` arrays.

2. **Check parity offline** with the evaluation venv's NumPy (Python analyzes vectors only; it does not load the model):

```sh
/path/to/evaluation/venv/bin/python tools/semantic-search/check-parity.py \
  --evidence-root /absolute/semantic-search-evidence \
  --candidate-dir /absolute/candidate --variants c \
  --model-pin-manifest /absolute/verified-download-manifest.json \
  --output /absolute/parity-result.json
```

Run it once per backend, on that backend's own form-`c` output, with a separate `--candidate-dir` and `--output` for CPU and Metal.

3. **Run the small real-model fixture test** (repeat with `TRELLIS_PARITY_BACKEND=cpu`; ignored by default and fails if the model directory is missing):

```sh
TRELLIS_PARITY_MODEL_DIR=/absolute/private/model-directory \
TRELLIS_PARITY_BACKEND=metal \
cargo test --locked --features test-support,metal --test core \
  search_embed::pinned_real_model_matches_saved_fixture -- --exact --ignored --nocapture
```

Keep the full corpus and model weights outside Git. Use an isolated `CARGO_TARGET_DIR`, preserve failed inputs/results, and record source/lockfile hashes, model pin, backend, dtype, prompts, and batch policy with the run. Only timed performance measurements and full `./tools/verify` need the shared verify lock; numerical parity runs unlocked.

**Two separate claims:** Offline tests (`saved_voyage_vectors_match_independent_float64_postprocessing` on `7` saved vectors plus tiny deterministic architecture tests) verify postprocessing and layer logic, **not** full Voyage-model inference parity. Full parity requires the real external weights across all `6,722` cards and `50` queries.

## Pinned model and runtime design

- **Pinned revision:** `voyageai/voyage-4-nano@5fb34e870f49f19e79c94d5e118f5ee730133279` (Apache-2.0). Compared with evaluation revision `433ece5e27a1611e9360dd7134ecaaf79fb3681d`, only the README differed; weights, tokenizer, custom modelling code, and pooling/config files are identical.
- **Weight SHA-256 (`model.safetensors`):** `3dae0c63c81dcab79ac213af331940a1bf2b8a53ec8646be878552890291ad30`. The runtime verifies supported files before loading and never executes the model's Python file.
- **Crates:** `candle-core` `0.11.1`, `candle-nn` `0.11.1`, `tokenizers` `0.23.2`. A private Qwen3 adaptation supplies bidirectional key-padding attention (Candle's public Qwen3 is causal-only), keeping `128`-wide heads, per-head Q/K norm, split-half RoPE, learned tokenwise `1024→2048` projection, masked mean pooling over prompt+body tokens, and post-pool normalization (no KV cache or generation).
- **Output representation:** Production output is `1024`-dimensional `int8`. The `2048`-dimensional float intermediate exists only under `test-support` for parity comparison.

### Input, compute, and int8 rules

- **Bounds:** `MAX_BATCH = 16` inputs per standard call (prepared bucketed document batches allow up to `128` inputs within `8,192` token-work units = `16 × 512`), `512` tokens including prompt, and UTF-8-safe pre-tokenization truncation at `16,384` bytes (the largest saved benchmark card is `3,811` bytes).
- **Prompts and padding:** Query and document prompts keep their exact trailing space; whole prompted strings are trimmed as in SentenceTransformer before tokenization; padding is right-aligned and excluded from attention and pooling; no BOS/EOS tokens are inserted.
- **Precision and backend:** CPU is explicit; Metal requires `--features metal` with no silent fallback. Compute runs in `f32`; the token-embedding table stays in `bf16` and widens gathered rows to `f32` before layer 0 (#1247).
- **Int8 quantization:** Takes the `1024`-dim prefix, computes `maxabs / 127`, scales `coordinate / scale` in `f64`, and rounds ties-to-even (skipping prefix L2 normalization, which cancels in the scale and would depend on BLAS reduction order: an exact test against NumPy's `f32` prefix normalization failed at two half-step coordinates). Retrieval normalizes the stored `int8` direction. Historical benchmarks measured `full-2048` document-only `int8` and float `1024`-prefix separately, not combined `1024/int8` on both documents and queries, so don't attribute their results to the production representation.

## Observed results

### Restored reference, Candle 0.11.1 (#1323)

Repeated on `main` at `a1ed290b` (Candle `0.11.1` with #1287 `bf16` token table, serial batches of `16`, `f32`, saved order) against the restored byte-identical reference corpus:

| Backend | Result | Minimum card cosine | Full-vector R@5 / R@10 / MRR (ref `0.44 / 0.56 / 0.28623468`) | Query minimum cosine |
| --- | --- | --- | --- | --- |
| Metal | pass | `0.99964637` | `0.44 / 0.56 / 0.28934607` | `0.99993938` |
| CPU | pass | `0.99964625` | `0.44 / 0.56 / 0.28934607` | `0.99993938` |

Combined `1024/int8` on both documents and queries measured `0.48 / 0.60 / 0.29600597` on both backends (diagnostic).

### Historical slice-1 baseline, Candle 0.11.0 (#211)

The owner accepted form `c` on these results. The full per-card and per-query reports behind them were lost with the original reference corpus; the numbers below are what remains.

Release Metal inference covered all `6,722` cards in forms `a`, `b`, and `c` plus `50` queries (full CPU covered form `c` only, with minimum card cosine `0.99964625` and R@5/R@10/MRR `0.44 / 0.56 / 0.28934607`):

| Form | Minimum card cosine (Metal) | Full-vector R@5 / R@10 / MRR |
| --- | --- | --- |
| `a` | `0.99984729` | `0.26 / 0.34 / 0.24631224` (diagnostic; R@10 `0.36→0.34`, MRR `+0.00032145`) |
| `b` | `0.99930525` | `0.40 / 0.44 / 0.25997247` (diagnostic; MRR `−0.00001315`) |
| `c` | `0.99964637` | `0.44 / 0.56 / 0.28934607` (accepted; MRR `0.28623468→0.28934607`, query min `0.99993938`) |

Slice-1 verification also passed `./tools/verify` on Rust `1.99.1` (`1,510` Rust tests, `7` skipped) and standalone Metal clippy. Unlocked inference runs establish numerical correctness, not controlled timing benchmarks.
