# trellis-pyrefly-driver

Trellis's resident Pyrefly driver (#1508). A daemon's automatic `pyrefly` runs use it, when it is
qualified, to keep one Pyrefly state warm and emit closed SCIP deltas (#1416) instead of a full
`pyrefly check --report-scip` per edit. Its full emission equals the CLI's.

## Sources

- It links Pyrefly's crates at the pinned release, **1.6.0-dev.2** (commit `1747027061d8`), the
  same source as the pinned `pyrefly` binary (#1506).
- It carries one three-hunk patch, `pyrefly-driver.patch` (#1507 condition C1), all three small
  enough to offer upstream:
  - `pub mod report`, so the driver can use the SCIP writer;
  - a public `Transaction::discard_queued_steps`, which a commit after the writer's post-solve
    queries needs (the CLI's watch path calls it too);
  - last-document-wins in `ScipWriter::write_document`: an incremental transaction can solve a
    module twice, and the writer's sort then picks either copy.
- `tools/resident-pyrefly/build.py prepare` fetches the pinned commit into `vendor/pyrefly`,
  checks that git names that commit, and applies the patch.
- It is its own Cargo workspace. Trellis's `cargo build` and its CI lanes never compile it.

A re-pin moves the commit and re-qualifies the driver.

## Build, release and pin

- **Build:** `python3 tools/resident-pyrefly/build.py build [--target T] [--target-dir D]`. It
  prints the binary's path and SHA-256.
- **CI:** a pull request that changes the driver runs `.github/workflows/pyrefly-driver.yml`:
  one Linux build, its tests and lints, and the equality harness against the pinned `pyrefly`
  CLI on the probe corpus, `rich` and Trellis's own Python files.
- **Release:** a tag `pyrefly-driver-<first 12 hex of build.py source-hash>` builds the driver
  for the release targets (Linux in the glibc 2.31 image), runs the harness on each, and
  publishes `trellis-pyrefly-driver-<target>` with its `.sha256`.
- **Pin:** run `tools/resident-pyrefly/harness.py` on the published binary, then record Pyrefly's
  `deltaMode` in the hardware profile (`driverSourceSha256`, `driverSha256` per target,
  `pyreflyVersion`, `qualification`; amendment A4). A Trellis release then fetches the pinned
  binary for each target and ships it beside `trellis`. Without a qualified driver, automatic
  runs keep `pyrefly check`. `driverSha256` names only targets whose published binary passed
  the full harness on that target, so an unpinned target keeps `pyrefly check`. The full
  result is checked in as `tools/resident-pyrefly/qualification-<tag>.json`, and a Linux
  target's as `qualification-<tag>-<target>.json`: dispatch
  `.github/workflows/resident-driver-qualify.yml` (#1554), which runs the published binary on
  each Linux target's own runner and uploads its record. The Trellis
  corpus is Trellis's own Python files, exported with `git archive`, not a checkout that also
  holds the fetched `rich` corpus.

## Protocol

As #1417's and #1419's resident drivers: NDJSON on stdin and stdout, one request at a time, run
in the server's worktree as `trellis-pyrefly-driver --driver-sha256 <hex> -- <the batch row's
pyrefly check arguments, without --report-scip>`. See the header of `src/main.rs`; the reload
triggers and the site-packages fingerprint are `src/reload.rs`.
