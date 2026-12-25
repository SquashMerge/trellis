# `trellis-rust-analyzer-driver`

Trellis's resident `rust-analyzer` driver. When qualified for the host target, automatic `rust-analyzer` runs keep one analysis state warm and emit closed SCIP deltas plus an expansion sidecar instead of running `rust-analyzer scip .` on every edit. Its full SCIP emission is byte-identical to the target toolchain's CLI.

This directory is its own Cargo workspace; Trellis's main `cargo build` and CI lanes never compile it.

## Build, release, and qualify

- **Build locally** (prints binary path and SHA-256):

  ```sh
  python3 tools/resident-ra/build.py build
  ```

  Optional flags: `--target <triple>`, `--target-dir <dir>`. `python3 tools/resident-ra/build.py prepare` verifies the published `ra_ap_ide` `.crate` SHA-256, unpacks it into `vendor/`, and applies `ide-compute-only.patch`.

- **PR CI:** `.github/workflows/rust-analyzer-driver.yml` runs on driver PRs (`ubuntu-24.04`, toolchain `1.99.1`): build, fmt, clippy, tests, and the equality harness on the `6` fixture corpora (`targets`, `packages`, `dispatch`, `inheritance`, `build-inputs`, `expansions`).
- **Release tag:** Pushing `ra-driver-<first 12 hex of build.py source-hash>` builds all three release targets (Linux in the glibc `2.31` image), runs the fixture harness on each, and publishes `trellis-rust-analyzer-driver-<target>` with its `.sha256`. Builds are not bit-reproducible, so pins always name the published release bytes.
- **Qualify macOS locally:** Run `tools/resident-ra/harness.py` (version `4`) on the published binary against the fixtures and the Trellis checkout, then commit `tools/resident-ra/qualification-<tag>.json`. Each `build.rs` input on the Trellis checkout (~`90` documents) restarts the driver once, so the full run takes several hours—give the heavy lease a long timeout.
- **Qualify a Linux target in CI:** Dispatch `.github/workflows/rust-analyzer-driver-qualify.yml` from the default branch:

  ```sh
  gh workflow run rust-analyzer-driver-qualify.yml -f tag=ra-driver-<12 hex> -f target=<triple>
  ```

  The workflow verifies the tag, `.sha256`, and release asset digest, then shards `harness.py --shard K/N` across `8` jobs by default (each hosted job has a 6-hour limit; increase `shards` if one times out) over all `10` qualification corpora (including the Trellis checkout at the tag with `24` generated steps). `tools/resident-ra/merge.py` merges the shards into `qualification-<tag>-<target>.json`, passing only if every shard passed, with equal full emissions at the start and end and a passing cancel probe, saw identical manifest and step-plan hashes, and together covered every document and step exactly once.
- **Pin in the hardware profile:** In a pin PR, commit the qualification record and update `deltaMode` (`driverSourceSha256`, per-target `driverSha256`, `rustAnalyzerVersion`, `qualification`) in `docs/semantic-evidence/hardware/mac-mini-m5-pro-v1.json`. Only targets whose own full harness passed belong in `driverSha256` (the release workflow's fixture harness alone does not qualify a target); unpinned targets keep batch `rust-analyzer scip`. A re-emitted document passes on byte equality or admitted-evidence equality (every Decision 0002 digested field, including symbol relationships).

## Pinned source and patch

- **Upstream pin:** crates.io `ra_ap_*` release **`0.0.346`**, matching Rust `1.99.1`'s `src/tools/rust-analyzer` (`58cf8f9c`; sources differ only by crate rename). Moving the toolchain requires updating `ra_ap_*` and re-qualifying. The driver reports the host toolchain's own `rust-analyzer --version` (macOS and Linux abbreviate the commit hash differently) so full output matches that target's CLI byte for byte.
- **Patch (`ide-compute-only.patch`, 14 lines):** Adds `StaticIndex::compute_only` to `ra_ap_ide`, restricting the CLI's walk to chosen documents.

## Wire protocol (protocol 2)

NDJSON on stdin and stdout (`1 MiB` line limit, `64`-entry history), one request at a time, launched under `rustup run <toolchain>` in the server's worktree so it finds `rust-analyzer-proc-macro-srv` as the CLI does. See `src/main.rs` for request framing and `src/shape.rs` plus `src/main.rs` for dependent-document rules.

Protocol `2` adds the expansion sidecar (`src/extend.rs`, run after `emit` on the same snapshot without altering SCIP bytes):

- `ready` announces `expansions: 1` (the sidecar format version).
- Each `full` and `delta` request passes `expansions: "out/<name>.rax.json"` beside `output`.
- `done` returns `expansions: {bytes, sha256}`.

## Expansion sidecar (format 1)

One JSON document `{"v": 1, "documents": [...]}` with one entry per emitted document in artifact order (`{path, sha256, status, triggers, uses, generated, members}`). See the [local-topology amendment](../../docs/amendments/local-topology/1690-resident-ra-expansions.md).

- **`sha256` and `status`:** Echoed document SHA-256 and `complete` or `capped:<bound>` (a capped entry has no records).
- **`triggers` (sorted by range):** Every source-level macro invocation (`fnLike`, path through token tree), item attribute macro (`attr`, each stacked attribute separately), and direct `#[derive(...)]` path (`derive`; derives inside `cfg_attr` are not inventoried). Fields: SCIP `range`, `macro` symbol or `null`, `annotated` item name range (`null` for `fnLike`), `expansion` status (`complete`, `unobservable`, `expandError`, `depthLimit`, or `capped`), and counts (`descended`, `uses`, `generated`, `members`, `unresolvedLocal`, `unrepresentedCalls` for invocations without a classifiable callee name such as an immediately invoked closure literal).
- **`uses` (by occurrence index):** Non-definition SCIP occurrences inside a trigger that descend into an expansion, carrying `call` (true if any exact descent with the same symbol is a callee path's final segment or method call name) and `origin: "source"`.
- **`generated` (by `(trigger, symbol, origin)`):** Expansion identifier references without a source projection in this document; `origin` is `definitionBody` (from a `macro_rules!` or `macro` body) or `generated` (such as proc-macro call-site spans). Unresolved local targets increment `unresolvedLocal`.
- **`members` (by `(trigger, symbol)`):** Expansion-defined items and associated items without a source-projected name (`kind`, `displayName`, and `parent` symbol: impl self type, trait, or module). Built-in derives are not syntax expansions in `rust-analyzer`: their methods are reported in `members`, while their calls are not observable, so built-in derives (and triggers expanding to one or to a `cfg_attr` derive) have status `unobservable`.

Tokens belong to the source-level trigger whose expansion produced them; a trigger that re-emits another source-level trigger leaves that trigger's expansion to it and is `complete` only if that inner trigger is.

**Per-trigger and per-document bounds:** depth `16`, `4,096` expansions per trigger, and per document `10,000` triggers (checked before expansion), `1,000,000` expanded tokens, `50,000` `generated` records, and `10,000` `members`.

**Harness v4 sidecar checks:** Verifies echoed digests, document coverage, start-vs-end byte equality, single-document emission vs. full emission, and every re-emitted and inherited base entry after each edit step against a fresh full emission (`sidecarOnly` steps must change a sidecar entry without changing its SCIP bytes).
