# Amendment (#1419): rust-analyzer's resident row runs the released driver

- **Issue:** [#1419](https://github.com/SquashMerge/trellis/issues/1419)
- **Owner ruling:** the #1419 design was approved with recommendations Q1–Q10: closed SCIP deltas from a resident driver, released per target and pinned per target, under the producer ID `rust-analyzer`, covered by the existing trusted approvals, with the conservative body-only dependents rule, kept build data, a restart on an inputs change, #1417's cadence floors with an in-band cancel, and a byte-identical harness; the driver is built from the crates.io `ra_ap_*` crates that match the pin and carries the `StaticIndex::compute_only` patch (owner, 2026-12-02; recorded on [#1419](https://github.com/SquashMerge/trellis/issues/1419))
- **Date:** 2026-12-02
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1419 rulings (2026-12-02/03: the resident rust-analyzer driver, its release and pin flow) and Decision 0017 Amendment 8 as amended by #1498, as confirmed in review.
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660)

This also amends the "Approval and trust" rule of [#1420: resident producer servers](1420-resident-producer-servers.md)
and [#1417: a resident run is approved by its batch row's template](1417-resident-template.md).

rust-analyzer has a resident row. It runs `trellis-rust-analyzer-driver`, which Trellis releases
per target beside `trellis`, built from the pinned toolchain's rust-analyzer source (the crates.io
`ra_ap_*` release that equals it) with one carried patch to `ide`. The row is trusted only, as
the batch row is, and a resident run is approved by the batch row's template under #1417. The
driver and its SHA-256 are a `generation.runtime` entry (`trellis-rust-analyzer-driver`), not part
of `templateSha256`, so a driver change needs no re-approval. The producer ID stays
`rust-analyzer`: a full emission is byte-identical to `rust-analyzer scip`, which the equality
harness checks for every pin.

- **Command.** The server runs `rustup run <pinned toolchain> ../driver/trellis-rust-analyzer-driver
  --driver-sha256 <hex>` in its worktree, with the batch row's environment (`CARGO_TARGET_DIR`
  is `<server>/target`) and, when the project has settings, `--config-path` naming the server's
  settings file. Its `driver/` holds a copy of the installed binary that Trellis wrote, and the
  copy must have the qualified hash. The ready line names the driver hash and the pinned
  rust-analyzer version; both must match.
- **Qualified only.** The resident row is used only when the installed driver's SHA-256 is the
  one the pin's delta mode qualifies for the build's target
  ([#1419: rust-analyzer's qualified delta mode](../0017-conformance-corpus-storage-and-producers/1419-rust-delta-mode-pin.md)).
  Otherwise an automatic run keeps the batch command and records `resident: no driver` or
  `resident: not qualified`. `producer doctor` reports the driver as a `residentDelta`
  prerequisite, which does not change the producer's state.
- **Echoed texts.** Each `done` reply must name the SHA-256 of every document text the driver
  analysed for it, every document of its artifact included (a delta's retained outputs too).
  Each must be the captured revision's, as the server's `worktree.json` records it. A missing
  echo, a document of the artifact without one, or another text fails the use, which falls
  back to the batch command.
- **Build inputs.** The server ran the build scripts and built the proc macros once, at start.
  A request names the step's Rust documents and its other documents; when one is an input of a
  build script or a proc macro (a build script's or proc-macro crate's source, a path a build
  script names with `rerun-if-changed`, every loaded build-script and proc-macro root wherever
  the manifest puts it, any file of a package whose build script names none, or any file of a
  proc-macro package or its local dependencies), removes any loaded target's root, or adds or
  removes a file where
  Cargo discovers a target by name alone (`build.rs`, `src/main.rs`, `src/lib.rs`, `src/bin`,
  `examples`, `tests` or `benches`), the driver applies nothing and answers `reload`, and the run
  restarts the server as for an inputs change. Build inputs are what the worktree holds: the
  captured documents of every language and the retained config and dependency inputs. A file
  Trellis neither captures nor retains is in neither a batch run's worktree nor a server's, so
  both see the same tree; the harness's driver-level fixtures may also supply such files
  directly.
- **Version.** The driver reports, and writes into its metadata, the toolchain's own
  `rust-analyzer --version`, which differs between targets of one release (the commit hash is
  abbreviated differently); the ready line's version must be the pin's.
- **Inputs change.** When a use's sync changes the server's inputs (a manifest, the lockfile or
  the settings file), the run stops the server, not as a failure
  (`stopped: inputs changed`), and starts a new one once, whose first use records
  `resident: full (inputs changed)`. An acquisition that finds a server whose stop is already
  asked for waits for that stop instead of refusing as busy, so the restart, and the build data
  the stop keeps, follow it.
