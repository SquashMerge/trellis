# Manual `metrics:v1` whole-revision benchmark

Manual benchmark for complete `revision` metrics responses on the `trellis-synthetic-cohorts-v1` `medium` (`1,000` files, `16,777,216` source bytes) and `large` (`10,000` files, `134,217,728` source bytes) cohorts. It is **not a CI performance gate**.

It never samples, requests aggregate-only data, raises the production `300`-second work deadline or `64 MiB` response cap, or counts an error as a full measurement. For observed results and failed attempts, see [2026-10-18.md](2026-10-18.md) (owner retry authorization: [issue #120 comment](https://github.com/SquashMerge/trellis/issues/120#issuecomment-6244174345)).

## Quick start: generate, build, and benchmark

Prerequisites: Python 3, Node.js, the Rust toolchain in `rust-toolchain.toml`, native build tools, and at least `15 GiB` of temporary disk space for the large index. Run one benchmark at a time.

```sh
export CARGO_TARGET_DIR=/tmp/trellis-factory-120-bench-target
mkdir -p /tmp/trellis-factory-120-metrics-bench
node tools/synthetic-cohorts/generate.mjs --out /tmp/trellis-factory-120-metrics-bench/generated
cargo build --locked --release --bin trellis
python3 tools/metrics-bench/run.py --binary "$CARGO_TARGET_DIR/release/trellis" --cohort medium --transport http --generated /tmp/trellis-factory-120-metrics-bench/generated --output-dir /tmp/trellis-factory-120-metrics-bench/results-release
python3 tools/metrics-bench/run.py --binary "$CARGO_TARGET_DIR/release/trellis" --cohort large --transport http --generated /tmp/trellis-factory-120-metrics-bench/generated --output-dir /tmp/trellis-factory-120-metrics-bench/results-release --file-on-error
```

The generator also writes `small` (`manifest.json` records seeds, sizes, checksums, and totals), which this benchmark ignores. Before indexing, `run.py` verifies `1,000` (`medium`) or `10,000` (`large`) on-disk source files.

For a fresh home, `run.py` starts `trellis serve --workspace <generated>/<size> --bind 127.0.0.1:0 --token-file <external-token>`, discovers `rootKey` via `GET /api/checkouts`, enqueues `POST /api/checkouts/{rootKey}/index`, and polls `GET /api/checkouts/{rootKey}/jobs/{id}` until `state=done`. Indexing can exceed `1,200` seconds; its setup backstop is `7,200` seconds, separate from the `300`-second metrics deadline (`335`-second HTTP/CLI revision client timeout, `45`-second CLI file timeout). If setup stops after an index job was accepted, rerun with `--resume-index` and the same `--output-dir` instead of enqueueing a second job.

## CLI flags

| Flag | Required | Meaning |
| --- | --- | --- |
| `--binary <path>` | Yes | Path to the `trellis` executable to test. |
| `--cohort medium\|large` | Yes | Cohort size to measure. |
| `--transport http\|cli` | Yes | Measure over loopback HTTP or `trellis metrics --json`. |
| `--generated <dir>` | Yes | Directory created by `tools/synthetic-cohorts/generate.mjs`. |
| `--output-dir <dir>` | Yes | Directory for appended `<cohort>-<transport>.jsonl` reports and logs. |
| `--resume-index` | No | Poll an already accepted index job instead of enqueueing a new one. |
| `--reuse-home <dir>` | No | Reuse an existing isolated benchmark `HOME` (requires `--pin`). |
| `--pin <gen:rev>` | No | Exact `indexGeneration:indexRevision` pin to query (requires `--reuse-home`). |
| `--token-file <path>` | No | Token file to use (defaults inside `<output-dir>` or beside `<reuse-home>`). |
| `--file-on-error` | No | When a pin is already known, still run the Java file check if the full revision fails; never runs a warm full revision after a failed cold run. |
| `--file-only` | No | Run only one pinned file request after checking the recorded index job is terminal (requires `--reuse-home` and `--pin`). |
| `--file-path <path>` | No | Relative file path for `--file-only` (for example `java/Cmedium0000.java`). |

## Reuse an existing index for a cold cache

To reuse an already indexed isolated `HOME` (as in the 2026-10-18 release rerun) without re-indexing, pass `--reuse-home`, `--pin`, and `--token-file`. Each run verifies the generation and checks that the pin is not newer than head; the pinned metrics request itself decides whether the revision is still retained.

The paths and pins below are from that run. Replace `--reuse-home`, `--token-file` and `--pin` with your own.

Run `medium` over HTTP:

```sh
python3 tools/metrics-bench/run.py --binary "$CARGO_TARGET_DIR/release/trellis" --cohort medium --transport http --generated /tmp/trellis-factory-120-metrics-bench/generated --output-dir /tmp/trellis-factory-120-metrics-bench/results-release --reuse-home /tmp/trellis-factory-120-metrics-bench/results/medium-http-home --pin e8a17415-0fa6-435c-822c-5df7b847fe3d:2 --token-file /tmp/trellis-factory-120-metrics-bench/results/medium-http-token
```

Stop only the completed benchmark daemon before switching transports so the in-memory memo starts empty. Check the PID and command line first:

```sh
BENCH_PID=$(lsof -t '/tmp/trellis-factory-120-metrics-bench/results/medium-http-home/Library/Application Support/dev.squashmerge.trellis/run/daemon.lock')
ps -p "$BENCH_PID" -o command
kill -TERM "$BENCH_PID"
```

On Linux, the daemon lock is `<home>/.local/share/trellis/run/daemon.lock`. Always locate the benchmark daemon via its election lock rather than guessing a socket path (long macOS paths use a hashed `/tmp/trellis-*` directory). Never copy a benchmark index into your real `HOME`, and only signal an isolated benchmark daemon when idle.

Run `medium` over CLI:

```sh
python3 tools/metrics-bench/run.py --binary "$CARGO_TARGET_DIR/release/trellis" --cohort medium --transport cli --generated /tmp/trellis-factory-120-metrics-bench/generated --output-dir /tmp/trellis-factory-120-metrics-bench/results-release --reuse-home /tmp/trellis-factory-120-metrics-bench/results/medium-http-home --pin e8a17415-0fa6-435c-822c-5df7b847fe3d:2 --token-file /tmp/trellis-factory-120-metrics-bench/results/medium-http-token
```

If a pinned file request returns `storage_busy`, confirm `GET /jobs/current` is terminal and the pin still belongs to the index, then retry that single file once:

```sh
python3 tools/metrics-bench/run.py --binary "$CARGO_TARGET_DIR/release/trellis" --cohort medium --transport http --generated /tmp/trellis-factory-120-metrics-bench/generated --output-dir /tmp/trellis-factory-120-metrics-bench/results-release-file-retry --reuse-home /tmp/trellis-factory-120-metrics-bench/results/medium-http-home --pin e8a17415-0fa6-435c-822c-5df7b847fe3d:2 --token-file /tmp/trellis-factory-120-metrics-bench/results/medium-http-token --file-only --file-path java/Cmedium0000.java
```

Stop the idle `medium` daemon, then run `large` over HTTP, stop the idle `large` daemon, and run `large` over CLI:

```sh
python3 tools/metrics-bench/run.py --binary "$CARGO_TARGET_DIR/release/trellis" --cohort large --transport http --generated /tmp/trellis-factory-120-metrics-bench/generated --output-dir /tmp/trellis-factory-120-metrics-bench/results-release --reuse-home /tmp/trellis-factory-120-metrics-bench/results/large-http-home --pin caa9c854-a489-4b72-969c-cae874135ceb:2 --token-file /tmp/trellis-factory-120-metrics-bench/results/large-http-token --file-on-error
```

```sh
python3 tools/metrics-bench/run.py --binary "$CARGO_TARGET_DIR/release/trellis" --cohort large --transport cli --generated /tmp/trellis-factory-120-metrics-bench/generated --output-dir /tmp/trellis-factory-120-metrics-bench/results-release --reuse-home /tmp/trellis-factory-120-metrics-bench/results/large-http-home --pin caa9c854-a489-4b72-969c-cae874135ceb:2 --token-file /tmp/trellis-factory-120-metrics-bench/results/large-http-token --file-on-error
```

## Reading the output

Each run appends JSONL records to `<output-dir>/<cohort>-<transport>.jsonl` (use a fresh `--output-dir` for a clean report, or separate runs by their `setup` entry and `binary` path).

- **Timing (`elapsedSeconds`):** measured via `time.perf_counter()` from request start until every byte is received and JSON is parsed. Index and server setup are outside timed requests.
- **Sizes (`responseBytes`):** full uncompressed HTTP response body, or full pretty-printed CLI `--json` stdout.
- **Validity (`validFullResponse`):** requires every file (`1,000` for `medium`, `10,000` for `large`), every expected directory (`9` or `44`, including root), zero revision-level declaration rows, and all `12` default metrics. `callablesComputed` sums per-file declaration counts; every declaration is computed even though revision responses omit declaration rows.
- **Warm and file checks:** the runner sends a second warm revision request with the same pin, then a pinned Java `file` scope request to verify declaration rows. `--file-only` never substitutes for a revision result.
- **Failures (exit `2`):** HTTP 408 `deadline_exceeded`, HTTP 409 `storage_busy`, nonzero CLI exit, parse error, or client timeout are never successful full responses. Error body bytes are recorded as error bytes, not DTO sizes. Do not raise timeouts, silently retry failed full requests, or extrapolate sizes from errors.
- **Environment sensitivity:** reproduce timings only under matching OS, CPU, and process load; an active watcher, `catchingUp`, or competing processes affect results.
