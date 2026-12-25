# Manual metrics oracle regeneration

Standalone Cargo workspace for regenerating reference goldens from two external metrics oracles (`arborist-metrics` and `rust-code-analysis`). It is not part of Trellis's Cargo workspace or dependencies, and **CI never runs regeneration**.

## Commands

Run from the repository root:

- **Verify committed pins offline (no network):**

  ```sh
  python3 tools/metrics-oracle/regenerate.py
  ```

  Checks the SHA-256 digests of both committed lockfiles (`tools/metrics-oracle/Cargo.lock` and `tools/metrics-oracle/rust-code-analysis-v0.0.25.Cargo.lock`) and the `arborist-metrics` Git revision before doing any work.

- **List the 18 tracked sources and golden stems offline:**

  ```sh
  python3 tools/metrics-oracle/regenerate.py --inventory-json
  ```

- **Regenerate all 18 raw golden pairs (requires network for the fresh RCA clone):**

  ```sh
  python3 tools/metrics-oracle/regenerate.py --regenerate
  ```

  Clones `rust-code-analysis` into a temporary directory outside the repository, builds both oracles in temporary build targets, regenerates raw outputs for all `18` sources (`12` metrics fixtures, `2` extraction fixtures, and `4` medium-cohort templates) using repository-relative source paths, and removes the temporary checkout and build targets when done.

## Updating `comparisons.json`

`regenerate.py --regenerate` intentionally never edits `comparisons.json`. After regenerating goldens:

1. Review all changed JSON files under `tests/fixtures/metrics/golden/`.
2. Capture actual Trellis native facts and compute actual native metrics—never copy oracle values into native columns.
3. Correlate function rows by exact name and 1-based inclusive physical line boundaries, comparing only metrics and granularities actually emitted by each oracle (RCA file-wide Halstead and MI variants do not substitute for per-declaration metrics).
4. Reconcile `comparisons.json` explicitly with native scores, fixture-only native syntax IDs, comparable per-function fields, and explained divergences or unavailability.
5. Commit both lockfiles and the reviewed goldens.

The offline integration test re-extracts all `18` sources and checks every emitted oracle row and registered numeric cell without executing either oracle binary.

## Pinned oracles and manual commands

Always invoke both oracles from the repository root with repository-relative source paths so committed Arborist `path` and RCA `name` fields match.

### `arborist-metrics`

- **Pin:** `https://github.com/StrangeDaysTech/arborist-metrics.git` at `d246d2e465346cbc2a7cc468d34ddbb7d77d5a0a` (`0.1.3`), with `default-features = false` and features `java`, `python`, `javascript`, `rust`.
- **Committed lockfile SHA-256 (`tools/metrics-oracle/Cargo.lock`):** `adb7081bf5aa0cd44dbc7044656c1c0ef75d99e75cb3cbff2d8253b2dd1e5682`.
- **API notes:** Uses `analyze_source` and `FunctionMetrics { name, start_line, end_line, cognitive, cyclomatic, sloc, ... }`; emits no byte spans or lambda rows.

```sh
cargo run --locked --manifest-path tools/metrics-oracle/Cargo.toml --release -- rust tests/fixtures/metrics/rust/controls.rs
```

### `rust-code-analysis` (RCA v0.0.25)

- **Pin:** `https://github.com/mozilla/rust-code-analysis.git` at `57ab3973b53e7bf392d925cd5e6c6e889b8c22c0` (`0.0.25`).
- **Committed lockfile SHA-256 (`tools/metrics-oracle/rust-code-analysis-v0.0.25.Cargo.lock`):** `69c4a0417d22f15143a3683060132421f9add3550ba53f2d43861a94850c9379`.
- **Lockfile rule:** Always copy the committed `rust-code-analysis-v0.0.25.Cargo.lock` into the temporary checkout; generating a fresh lockfile during regeneration is forbidden. (During initial lock creation, `cargo generate-lockfile` picked an incompatible `tree-sitter@0.27.1` through `tree-sitter-rust`; `cargo update -p tree-sitter@0.27.1 --precise 0.20.9` produced the committed lock without modifying any upstream file.)

Make the temporary checkout outside the repository and verify `HEAD` matches `57ab3973b53e7bf392d925cd5e6c6e889b8c22c0` before copying the lockfile and building:

```sh
git clone https://github.com/mozilla/rust-code-analysis.git <RCA_CHECKOUT>
git -C <RCA_CHECKOUT> checkout --detach 57ab3973b53e7bf392d925cd5e6c6e889b8c22c0
git -C <RCA_CHECKOUT> rev-parse HEAD
cp tools/metrics-oracle/rust-code-analysis-v0.0.25.Cargo.lock <RCA_CHECKOUT>/Cargo.lock
cargo build --locked --manifest-path <RCA_CHECKOUT>/Cargo.toml -p rust-code-analysis-cli --release
<RCA_CHECKOUT>/target/release/rust-code-analysis-cli --metrics --output-format json --paths tests/fixtures/metrics/rust/controls.rs
```

RCA emits a file-level unit record with nested `spaces`.
