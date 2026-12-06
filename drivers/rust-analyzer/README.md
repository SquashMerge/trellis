# trellis-rust-analyzer-driver

Trellis's resident rust-analyzer driver (#1419). A daemon's automatic `rust-analyzer` runs use
it, when it is qualified, to keep one analysis warm and emit closed SCIP deltas (#1416) instead of
a full `rust-analyzer scip .` per edit. Its full emission is byte-identical to the CLI's.

## Sources

- It links rust-analyzer's crates.io `ra_ap_*` crates at the release whose sources equal the
  pinned toolchain's `src/tools/rust-analyzer`: `0.0.346` for rust 1.99.1 (`58cf8f9c`). Every
  crate's `src/` was compared with the toolchain's; they differ only in the crate rename.
- It carries one 14-line patch to `ra_ap_ide`, `ide-compute-only.patch`
  (`StaticIndex::compute_only`: the CLI's walk, restricted to chosen documents).
  `tools/resident-ra/build.py prepare` writes the patched crate into `vendor/` from the
  published `.crate`, after checking its SHA-256.
- It is its own Cargo workspace. Trellis's `cargo build` and its CI lanes never compile it.

A toolchain re-pin moves `ra_ap_*` to the matching release and re-qualifies the driver. The
driver reports the toolchain's own `rust-analyzer --version`, which differs between targets of
one release (macOS and Linux builds abbreviate the commit hash differently), so its full
emission equals that target's CLI byte for byte.

## Build, release and pin

- **Build:** `python3 tools/resident-ra/build.py build [--target T] [--target-dir D]`. It prints
  the binary's path and SHA-256.
- **CI:** a pull request that changes the driver runs `.github/workflows/rust-analyzer-driver.yml`:
  one Linux build, its tests and lints, and the equality harness on the rust-analyzer fixtures.
  Trellis's own lanes are unchanged.
- **Release:** a tag `ra-driver-<first 12 hex of build.py source-hash>` builds the driver for
  the three release targets (Linux in the glibc 2.31 image), runs the fixture harness on each,
  and publishes `trellis-rust-analyzer-driver-<target>` with its `.sha256`. Builds are not
  bit-reproducible, so the pin names these published bytes.
- **Pin:** run `tools/resident-ra/harness.py` on the published binary with the Trellis checkout
  and the fixtures, then record rust-analyzer's `deltaMode` in the hardware profile
  (`driverSourceSha256`, `driverSha256` per target, `rustAnalyzerVersion`, `qualification`;
  amendment A4). A Trellis release then fetches the pinned binary for each target and ships it
  beside `trellis`. Without a qualified driver, automatic runs keep `rust-analyzer scip`.
  `driverSha256` names only targets whose binary passed this full harness on that target; the
  release jobs' fixture harness alone does not qualify a target, so an unpinned target keeps
  `rust-analyzer scip`. The full result is checked in as
  `tools/resident-ra/qualification-<tag>.json` (macOS, run locally) or
  `tools/resident-ra/qualification-<tag>-<target>.json` (a Linux target, run in CI). A re-emitted
  document passes on byte equality, or else on admitted-evidence equality, which compares every
  field Decision 0002 digests, each symbol's relationships included (harness version 3, #1545).
  On the
  Trellis checkout each `build.rs` input (about 90 documents) restarts the driver once, so the
  run takes several hours: give the heavy lease a long timeout.
- **Qualifying a Linux target:** after the release, dispatch
  `.github/workflows/rust-analyzer-driver-qualify.yml` from the default branch with the release
  tag and the target:
  `gh workflow run rust-analyzer-driver-qualify.yml -f tag=ra-driver-<12 hex> -f target=<T>`.
  It checks that the tag names its driver sources, downloads the published binary and checks it
  against its `.sha256` and the release's asset digest, and runs the harness on that target's
  runner under the pinned toolchain and its rust-analyzer. The corpora are the macOS
  qualification's: the fixtures above, the other `scip-rust-analyzer*` fixtures, the Rust
  producer fixture, and the Trellis checkout at the tag with 24 generated steps. A hosted job
  has 6 h, so `harness.py --shard K/N` splits the run over `shards` jobs (8 by default; dispatch
  again with more if a shard times out). Each shard makes every full, final and cancel check,
  and the order and step checks for every Nth document and step, and records the fingerprints
  of the whole document manifest and step plan and the indexes it checked.
  `tools/resident-ra/merge.py` joins the shards into one record. The record passes only if every
  shard passed, with equal full emissions at the start and end and a passing cancel probe, and
  if all shards saw the same manifest and plan and together checked each document and step
  exactly once. The
  run's `qualification-<tag>-<target>` artifact holds that record and the shards' logs. A pin
  pull request checks the record in and adds the target to `driverSha256`. A target gains a
  `driverSha256` entry only after its own full run passes.

## Protocol

As #1417's resident driver: NDJSON on stdin and stdout, one request at a time. The driver runs
under `rustup run <toolchain>` in the server's worktree, so it finds the toolchain's
`rust-analyzer-proc-macro-srv` as the CLI does. See the header of `src/main.rs`. The dependents
rule is `src/shape.rs` plus the macro-expansion check in `src/main.rs` (amendment A3).
