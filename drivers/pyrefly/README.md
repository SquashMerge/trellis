# `trellis-pyrefly-driver`

Trellis's resident Pyrefly driver. When qualified for the host target, automatic `pyrefly` runs keep one Pyrefly state warm and emit closed SCIP deltas instead of running a full `pyrefly check --report-scip` on every edit. Its full emission matches the pinned `pyrefly` CLI.

This directory is its own Cargo workspace; Trellis's main `cargo build` and CI lanes never compile it.

## Build, release, and qualify

- **Build locally** (prints binary path and SHA-256):

  ```sh
  python3 tools/resident-pyrefly/build.py build
  ```

  Optional flags: `--target <triple>`, `--target-dir <dir>`. Run `python3 tools/resident-pyrefly/build.py prepare` to fetch the pinned Pyrefly commit into `vendor/pyrefly`, verify the Git commit, and apply `pyrefly-driver.patch`.

- **PR CI:** `.github/workflows/pyrefly-driver.yml` runs on driver PRs (`ubuntu-24.04`): build, fmt, clippy, `cargo test --locked --release --features fault-injection`, and the equality harness (`tools/resident-pyrefly/harness.py`, version `2`) against the pinned `pyrefly` CLI on the probe corpus, `rich` (`15.0.0`), and Trellis's Python files.
- **Release tag:** Pushing `pyrefly-driver-<first 12 hex of build.py source-hash>` builds the driver for all three release targets (`aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, Linux inside the glibc `2.31` image), runs the harness on each, and publishes `trellis-pyrefly-driver-<target>` with its `.sha256`.
- **Qualify and pin:**
  1. Run `tools/resident-pyrefly/harness.py` on the published macOS binary, with Trellis's own Python files exported by `git archive` (not a checkout that also holds the fetched `rich` corpus), and save `tools/resident-pyrefly/qualification-<tag>.json`.
  2. For Linux targets, dispatch `.github/workflows/resident-driver-qualify.yml`, which downloads the published binary, verifies its `.sha256` and release digest, runs the harness on the target's own runner (against `probe`, `rich`, and an isolated `trellis` tag checkout without `corpora/rich`), and uploads `qualification-<tag>-<target>.json`.
  3. Record `deltaMode` (`driverSourceSha256`, per-target `driverSha256`, `pyreflyVersion`, `qualification`) in `docs/semantic-evidence/hardware/mac-mini-m5-pro-v1.json`. Only targets whose published binary passed the full harness appear in `driverSha256`; unpinned targets keep batch `pyrefly check`. Trellis releases fetch and package each target's pinned binary beside `trellis`.

## Pinned source and patch

- **Upstream pin:** Pyrefly **`1.6.0-dev.2`** (commit `1747027061d8`), matching the pinned `pyrefly` CLI binary. Moving the pin requires re-qualifying the driver.
- **Patch (`pyrefly-driver.patch`, 3 hunks):**
  1. `pub mod report` so the driver can call the SCIP writer.
  2. `pub fn Transaction::discard_queued_steps` needed to commit after post-solve queries (used by the CLI watch path too).
  3. Last-document-wins in `ScipWriter::write_document` so incremental solves that solve a module twice emit deterministically.

## Protocol

NDJSON on stdin and stdout (`PROTOCOL = 1`, `1 MiB` line limit, `64`-entry history), one request at a time, launched inside the server's worktree as:

```text
trellis-pyrefly-driver --driver-sha256 <hex> -- <batch pyrefly check args without --report-scip>
```

See `src/main.rs` for the full request/response header and `src/reload.rs` for reload triggers and site-packages fingerprinting.
