# Amendment (#1414): rust-analyzer keeps its build data between runs

- **Issue:** [#1414](https://github.com/SquashMerge/trellis/issues/1414), from the [#1403](https://github.com/SquashMerge/trellis/issues/1403) investigation
- **Owner ruling:** keep one rust-analyzer build-data target directory per checkout and producer, keyed by everything that changes its build outputs, discarded for a cold one when its integrity is in doubt, bounded in size and collected by GC ([#1414](https://github.com/SquashMerge/trellis/issues/1414), milestone 0.3)
- **Date:** 2026-11-30
- **Ratification:** Ratified by the supervisor on 2026-11-30 under the owner's amendment-ratification delegation (2026-11-08); it implements #1414's acceptance as filed with owner approval (2026-11-29).
- **Amends:** [T02 — Locations and store responsibilities](../../local-topology.md#t02--locations-and-store-responsibilities), [T06 — Rebuild and cleanup](../../local-topology.md#t06--rebuild-and-cleanup)

Every rust-analyzer run used to get an empty `CARGO_TARGET_DIR=<run>/target`, so it rebuilt
every build script and proc macro. A run now starts from the target directory the last
clean run of the same checkout and key left. The producer's command, its environment and
`planSha256` are unchanged; only what is in `<run>/target` when the producer starts changes.

**Placement (T02).** Producer state gains `build-data/`, created lazily like its other levels:
0700, owned by the current user, never a symlink, and refused with `invalid_request: unsafe
producer state`, never repaired. It holds at most one directory per producer,
`build-data/<producer>-<key>/`, which only rust-analyzer uses. `<key>` is 64 lowercase hex,
the SHA-256 of the canonical JSON of what changes the build outputs:

- the producer: its pin (version and pinned executable hash), its verified launcher and the
  rustup toolchain it runs on;
- the trust profile and the runtime executables (`rustup`);
- the declared caches, `RUSTUP_HOME` and `CARGO_HOME`;
- the settings (#717): the generated rust-analyzer config, which carries the Cargo features,
  and the settings' arguments.

The revision, the workspace, the run directory and the limits are not in the key. Cargo's own
fingerprints still decide what in the directory is rebuilt. Like the rest of the folder, the
directory is disposable derived state.

**Taking it.** After the controlled worktree is written and before the producer starts, the
run owner renames `build-data/<producer>-<key>` to `<run>/target` and syncs both directories,
so a power loss cannot leave a directory the producer then writes to under its kept name. It
removes that producer's directories under any other key. With none to take the run is cold,
as before. The run owns the directory until its producer phase ends. The one-run-per-checkout
producer slot (T09) is the only concurrency rule; nothing new.

**Keeping it.** When the producer phase ends, before phase cleanup, the owner renames
`<run>/target` back to `build-data/<producer>-<key>` (0700, directory synced), replacing any
directory that producer kept before, only when all of these hold:

- the producer exited with code 0, and the run was not cancelled;
- its group was proven `empty`, so no process is left to write to it;
- the regular files in it total at most 4 GiB, counted by a walk that follows no symbolic link.

Otherwise the directory is in doubt, or too large, and phase cleanup removes it with the
other phase directories, as before; the next run is cold. A directory therefore sits under its
kept name only when the last producer that wrote it exited cleanly. A run that fails, times
out, is cancelled or crashes holds it in its own run directory, where phase cleanup or the
crash sweep removes it. A fault while taking or keeping is written to the daemon's stderr and
leaves the next run cold; it never changes the run's outcome.

**Cleanup (T06).** Phase cleanup, count retention and the crash sweep scan only `runs/` and
`pickups/`, so they never touch `build-data/`, as for `approvals/`. GC removes it with the
checkout's producer state folder, and the orphan rule does the same for an orphaned folder.
**Disk use:** at most one kept directory per producer and checkout, of at most 4 GiB of
files. While a run runs, its `target/` stays unbounded, as before.

**Trust.** rust-analyzer runs only in the trusted profile. A run reuses outputs that an
earlier trusted run of the same checkout and key built, and runs no code that run would not.
