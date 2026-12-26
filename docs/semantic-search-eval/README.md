# Semantic search evaluation set and parity reference corpus

This directory holds the pinned evaluation sets used to measure retrieval quality (`queries.json` from #214 and the `exact-name-queries.json` supplement from #389) and the public manifest (`reference-corpus.json`) for the offline Candle parity reference corpus. These files measure retrieval quality and define no product behavior; [Decision 0018](../semantic-evidence/decisions/0018-semantic-symbol-retrieval.md) owns the ratified search contract.

## Release-gate check (every release)

Before every release, confirm the local parity reference corpus on the release machine is present and matches [`reference-corpus.json`](reference-corpus.json):

```sh
<root>/venv/bin/python tools/semantic-search/check-parity.py --verify-reference \
  --evidence-root <root> --model-pin-manifest <root>/verified-download-manifest.json
```

A missing or altered corpus blocks the release until restored or rebuilt (see [Rebuilding the reference corpus](#rebuilding-the-reference-corpus)).

## Parity reference corpus

The Candle parity check ([semantic-search-candle.md](../semantic-search-candle.md)) compares candidate Rust vectors against a saved local reference corpus (`6,722` cards, `voyage-4-nano` reference vectors, and saved evaluation). The corpus, evaluation venv, and model weights stay **outside Git** on the release machine under `--evidence-root`:

- `results/cards.jsonl`, `results/emb/`, `results/eval.json`, `eval/queries.json`
- `scripts/`, `venv/`, `models/voyage-4-nano/`
- `verified-download-manifest.json` and `KEEP.md`

Keep it in a permanent folder, outside any one issue's evidence: it has been lost twice.

[`reference-corpus.json`](reference-corpus.json) records the source commit, the Python package versions, and the SHA-256 of every pinned file. `tools/semantic-search/check-parity.py` pins the same hashes for the cards, queries, ordered IDs, harness scripts, `.npy` vectors, `eval.json`, and model pin manifest.

**Restoration history (#1323):** The original #214 evidence root was lost in November 2026 with no backup. #1323 rebuilt it by the original method, using the four harness scripts committed in [`tools/semantic-search/reference/`](../../tools/semantic-search/reference/) and the original package resolution timestamp. `scripts/evaluate.py`, `results/cards.jsonl`, and all four `voyage-4-nano` `.npy` arrays match the original pins byte for byte; `results/eval.json` was regenerated for `voyage-4-nano` alone, without the other models' entries, which the checker never reads. That copy was deleted in December 2026, and #1904 made the rebuild independent of the folder.

### Rebuilding the reference corpus

One command rebuilds the corpus in any folder. It needs an ARM64 Mac with `git`, `cargo` from [`rustup`](https://rustup.rs) (the snapshot pins its own toolchain) and [`uv`](https://docs.astral.sh/uv/). Run it under the shared heavy-run lease:

```sh
python3 tools/semantic-search/rebuild-reference.py --root <root>
```

- **What it does:** it builds the `693c32c` `trellis`, indexes that commit's snapshot in a private `HOME`, and makes the cards, the vectors (on the Mac's GPU) and the evaluation with the pinned scripts, Python packages and model.
- **What it checks:** every result against [`reference-corpus.json`](reference-corpus.json). It stops at the first difference, before the vectors if the cards differ.
- **After an interruption:** start it again. A step whose result is already right is skipped.
- **Downloads first:** `--downloads-only` fetches the packages and the model; that part needs no lease.
- **Time:** about 10 minutes from nothing on the reference Mac, downloads included (2026-12-24).

The release-gate check above covers the cards, queries, vectors, evaluation, scripts and model pin manifest. It doesn't check `models/` or `venv/`; the rebuild command does, and repeats only what is missing or wrong.

**The folder can be anywhere.** The snapshot has no `.git`, so its source-set ID is a hash of its folder's path, and every `sid:v1` declaration ID hashes that ID. The IDs are in the cards and the query answers, and their order shapes the cards. The corpus therefore uses the recorded `inputs.sourceSetId` as a **fixed name**: after indexing, the command copies what the cards need out of the index and recomputes each ID with that name. `source-set:v1:path-79e73f12…` was once the hash of a real folder's path; that folder isn't needed and no step uses it.

**Changing the reference:** a rebuild that doesn't reproduce the pinned vector hashes is a new reference, not a restore. It replaces the reference only with a recorded complete CPU and Metal parity re-run. Update `reference-corpus.json` and `check-parity.py`'s `SOURCE_HASHES` together.

## Historical 50-query evaluation set (`queries.json`)

`queries.json` (`format: "trellis-semantic-search-eval/v1"`, `repository: "SquashMerge/trellis"`) holds `50` queries, `82` answer slots (`73` distinct declarations), and `24` source files, resolved against every named declaration (including tests and fixtures) at `resolvedAt.commit`. All answers are production declarations (`role: production`).

```text
{
  format: "trellis-semantic-search-eval/v1",
  repository: "SquashMerge/trellis",
  resolvedAt: {commit, indexGeneration, indexRevision, extractorVersion},
  queries: [Query]
}
Query  = {id, category, query, answers: [Answer]}
Answer = {language, path, qualifiedName, kind, startLine, declarationId}
```

- **Categories:** `concept` (describes behavior without naming the identifier—the main test of semantic retrieval), `named` (prose sharing identifier words), `error` (verbatim production error/status text), and `js` (browser JavaScript competing in the same Rust+JS index; a language stratum, not a difficulty stratum).
- **Answer identity:** `declarationId` is the `sid:v1:` stable syntax ID at `resolvedAt.commit` (changes on path, name, container, or sibling ordinal edits, not body-only edits); `startLine` is a 1-based hint. To re-resolve after code moves, match `path`, `qualifiedName`, and `kind`, break ties by signature and nearest `startLine`, verify by reading the code, and update `declarationId` and `startLine`.
- **Correlation and caveats:** Several declarations answer multiple queries (`q27`/`e8`, `e5`/`q43`, `q11`/`q34`), so queries are not `50` independent trials. None of the `50` strings equals an answer's measured declaration name, so the set does not cover #389's rank-1 requirement for raw names. `named` and `error` are intentionally easy (lexically assisted) strata: an overall number is not evidence of semantic retrieval; the `concept` stratum is.
- **Any answer counts:** a query succeeds when any one of its answers is retrieved.
- **Metrics:** Cut ranked lists at depth `100`. Report **recall@5**, **recall@10** (fraction of queries with at least one answer in top `k`), and **MRR** (mean `1 / rank` of first answer, or `0` outside top `100`) overall and per category, plus missed-at-10 query lists. Keep `queries.json`, its 50-query denominator, resolved IDs, saved vectors, input hashes, and receipts unchanged, and never merge the #389 supplement into these metrics.

### Query construction and anti-restatement audit

1. **Blind drafting:** Queries were drafted from contracts, decisions, `CLAUDE.md`, and issue text before reading code ([`blind-drafts.txt`](blind-drafts.txt)), then mapped to code anchors and resolved mechanically to the innermost named declaration.
2. **First pass (`da2aa63`):** Dropped two drafts with no single code home ("racily clean mtime" re-hash and inline warning ordering); replaced five error-code queries with verbatim production error text.
3. **PR #214 review (`da2aa63`, `c4dcdb3`):** Fixed partial/wrong answers (`q01`, `q02`, `q09`, `q13`, `q19`, `q21`, `q31`), clarified mislabelled tasks (`q07`, `q24`, `q45`, `q46`), replaced test-only error `e6` with production message `"storage_busy: index journal sidecar present"`, and rewrote 16 `concept` queries (`q01`, `q02`, `q04`, `q05`, `q06`, `q10`, `q12`, `q13`, `q20`, `q21`, `q22`, `q25`, `q26`, `q28`, `q30`, `q31`) to remove answer-name words. (The reason for each change is in this file's Git history before #1914.)
4. **Measured overlap:** After review, `29` of `30` `concept` queries share zero split-identifier tokens (exact or `>=4`-char prefix) with their answers; `q02` shares only the stopword `"for"` from `read_revision_for`. `named` and some `js` queries (`q41`, `q43`, `q45`, `q46`) deliberately overlap and are reported separately.

## Separately pinned exact-name supplement (#389)

[`exact-name-queries.json`](exact-name-queries.json) (`format: "trellis-semantic-search-exact-name-eval/v1"`, SHA-256 `e097a948b727bc84037dc82031b61ccf63855221d93a2a1a9d69c4c1ab6a9789`) is a `6`-query supplement kept separate from the `50`-query historical set. It tests raw `read_status_for` and `enqueue_request` (snake_case), `renderSequence` (camelCase), and same-file production vs. test `compile` declarations across `any`, `production`, and `test` role filters.

- **Snapshot pin:** Resolved from the stopped private #379 native snapshot: index generation `7cec6dda-27a5-4682-9268-0f5e2fd74b24`, revision `1`, native revision `revision:v2:8375127b5ad1671bedc462032712e74575a954a1a9af6cbf6891b2afde0328f8`, `baseCommit` `49ca2fcccf0a82b801ae0761de314bccbc0512f4`, `sourceCommit: null` (captured bytes may include uncommitted work; per-file hashes are pinned). Re-resolve declarations at your own pin before reporting current-head results.
- **Reporting:** Report separately from the 50-query set: top-1 hit rate **with the required role**, exact-name group order (production before test for `any`), role-filter purity, and per-query old/new ranks, names, kinds, stored roles, and `matchedBy` by `shape` and role. Include every regression; any-answer R@10 alone does not show rank 1 or the right role, and the repeated `compile` queries are correlated checks, not independent trials. Distinguish lexical-only from hybrid results, and don't substitute the old BM25 candidate list for the amended lexical rule. No ranking run is implied by these labels: historical query vectors do not cover these strings, and historical card vectors say nothing about current cards.

## Running the evaluation harness (outline)

The original #211 benchmark harness ran locally outside Git:

1. Index `resolvedAt.commit` with a release `trellis` in an isolated `HOME`.
2. Read head declarations, headers, parameters, calls, and source bytes read-only from `index.db` to build cards.
3. Embed cards with each local model, rank by cosine similarity, and score.
