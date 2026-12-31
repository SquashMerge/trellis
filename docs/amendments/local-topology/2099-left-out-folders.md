# Amendment (#2099): changes in left-out folders

- **Issue:** [#2099](https://github.com/SquashMerge/trellis/issues/2099)
- **Owner ruling:** "Yes" to this text (owner, 2026-12-31)
- **Date:** 2026-12-31
- **Ratification:** ratified under the owner's ruling above, after both reviewers approved this text
- **Amends:** [T05 — Watch, capture, reassembly and publication](../../local-topology.md#t05--watch-capture-reassembly-and-publication)

**Changes in folders that the index leaves out don't count.** Changes inside folders that are always excluded, such as `.git` and `node_modules`, are ignored as before.

Once a comparison with the disk has completed and covered every reported change, whether or not it published an index, the watcher can also ignore a change if every path it names lies inside a folder that this comparison left out because it is ignored, hidden or always excluded. The same holds inside a folder created since then, if it is ignored, hidden or always excluded under the same rules and the comparison walked its parent folder. The new folder itself still counts, unless it is always excluded: for those folders themselves, the existing rule stays as it is. An ignored change neither starts an indexing attempt nor stops one. Changes to the running Trellis program and to rules files keep their effect wherever these files are.

If Trellis can't be sure, the change counts. This includes:

- symbolic links and paths through them;
- the left-out folders themselves, except those that are always excluded, for which the existing rule stays as it is;
- an ignored or hidden folder, or a folder above it, under a different spelling than on disk, also if only upper and lower case differ. Folders that are always excluded are ignored as before.

A rename event that names only one path inside a left-out folder can be ignored: if the other end is elsewhere, it has its own event.

This rule stops applying, and only the folders that are always excluded are ignored as before, after a change to an ignore file outside the left-out folders, after a folder that the comparison walked is removed or renamed, and after lost events. It applies again after the next such comparison. A watcher error is still ignored only if it names at least one path and every path it names is, or lies inside, a folder that is always excluded, and never if the watch limit is reached (#1387). After a watcher error that isn't ignored, Trellis stops watching the checkout and relies on the regular comparison.

As before, each attempt compares all indexed files and inputs with the disk before it publishes. If the watcher ignores a change that does matter, the next comparison finds it. The regular comparison is due 60 s after the last completed one. Until then, answers don't warn about that change.
