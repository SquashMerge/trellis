# Amendment (#1414): rust-analyzer keeps its build data between runs

- **Issue:** [#1414](https://github.com/SquashMerge/trellis/issues/1414), from the [#1403](https://github.com/SquashMerge/trellis/issues/1403) investigation; [#1445](https://github.com/SquashMerge/trellis/issues/1445) keeps it after a cancel
- **Owner ruling:** keep one rust-analyzer build-data target directory per checkout and producer, keyed by everything that changes its build outputs, discarded for a cold one when its integrity is in doubt, bounded in size and collected by GC ([#1414](https://github.com/SquashMerge/trellis/issues/1414), milestone 0.3); keep it also after a cancelled run whose group is proven `empty` ([#1445](https://github.com/SquashMerge/trellis/issues/1445), owner, 2026-11-30)
- **Date:** 2026-11-30
- **Ratification:** Ratified by the supervisor on 2026-12-01 under the owner's amendment-ratification delegation (2026-11-08); it implements #1414's acceptance as filed with owner approval (2026-11-29) and the owner-approved #1445 keep-on-cancel rule (2026-11-30).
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

**Reusable only when marked.** A kept directory is reusable only while it holds its marker,
the empty file `.trellis-kept`, which only the owner writes. A directory under a kept name
without it is a leftover: the next take discards it. A discard first removes the marker and
syncs the directory, and only then removes the rest, so a power loss can never bring a marker
back over partial contents. An unsafe kept directory, of this key or another, is refused like
any other unsafe producer state: it is neither used nor removed, and the run is cold.

**Taking it.** After the controlled worktree is written and before the producer starts, the
run owner takes the directory for the key: it removes the marker, syncs that removal, and only
then renames the directory to `<run>/target`. Whatever a crash or a power loss leaves under the
kept name afterwards is therefore unmarked. If the removal cannot be synced, or anything else
in the take fails, the take creates no `<run>/target` and the run is cold. The producer never
starts on a target a failed take may have left; if one exists and cannot be removed, the run
fails before the producer starts. The take also discards that producer's directories under any
other key. With none to take the run is cold, as before. The one-run-per-checkout producer
slot (T09) is the only concurrency rule; nothing new.

**Keeping it.** When the producer phase ends, before phase cleanup, the owner keeps
`<run>/target` only when all of these hold:

- the producer exited with code 0, or the run was cancelled, for any reason, while the producer
  ran (#1445): Cargo rebuilds what an interrupted build left unfinished, and never uses it as
  finished output;
- its group was proven `empty`, so no process is left to write to it;
- the regular files in it total at most 4 GiB, counted by a walk that follows no symbolic link.

A producer that exited nonzero, timed out or exceeded a limit, or whose group is not proven
`empty`, leaves its directory in doubt, and it is discarded.

Before anything else, the keep removes any marker the producer wrote into its own target and
syncs that removal. If that sync fails, nothing is staged and phase cleanup removes the
directory. The walk that counts the files also writes every regular file and directory in it to
stable storage (`fsync`), followed by one full flush (`sync_all`, which on macOS flushes the
drive's cache). So the contents are durable before the marker exists. A power loss can never
leave torn build data, or a marker the producer wrote, under a kept name. The keep discards the
directories that producer kept before. It renames `<run>/target` (made 0700) to
`build-data/<producer>-<key>`, unmarked. Then the owner writes the marker and syncs it. If the
marker cannot be written or synced, the marker is removed and the directory discarded. A cancel
does not change this: one that lands while the keep runs, or after it, ends the run
`cancelled` and leaves the keep to finish. Only a successful commit makes the directory
reusable; a fault at any point before it leaves nothing reusable, and the next run is cold.

Where a run's target directory ends up depends on when the run stops:

1. **Before the stage rename.** The directory is still the run's `target/`. A directory that is
   not kept stays there: a producer that failed, timed out or exceeded a limit, a group not
   proven `empty`, a directory too large, a failed stage sync, and a crash. Phase cleanup or the
   crash sweep removes it with the other phase directories, as before. A cancelled run whose
   group is proven `empty` goes on to the stage.
2. **Between the stage rename and the owner's commit.** The directory is under its kept name,
   unmarked. A failed commit makes the keep discard it there; a cancel does not stop the
   commit. A crash leaves it unmarked under the kept name, and the next take discards it.
3. **After the commit.** The build data is reusable, whatever then happens to the run.

In the first two windows the next run is cold. A fault while taking
or keeping is written to the daemon's stderr; it never changes the run's outcome, except a
target that a failed take left and that cannot be removed, above.

**Cleanup (T06).** Phase cleanup, count retention and the crash sweep scan only `runs/` and
`pickups/`, so they never touch `build-data/`, as for `approvals/`. GC removes it with the
checkout's producer state folder, and the orphan rule does the same for an orphaned folder.
**Disk use:** at most one kept directory per producer and checkout, of at most 4 GiB of
files. While a run runs, its `target/` stays unbounded, as before.

**Trust.** rust-analyzer runs only in the trusted profile. A run reuses outputs that an
earlier trusted run of the same checkout and key built, and runs no code that run would not.
