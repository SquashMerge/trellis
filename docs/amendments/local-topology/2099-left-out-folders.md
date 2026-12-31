# Amendment (#2099): changes in left-out folders

- **Issue:** [#2099](https://github.com/SquashMerge/trellis/issues/2099)
- **Owner ruling:** none yet; the owner has not seen this text
- **Date:** 2026-12-30
- **Ratification:** proposed, for the owner's approval
- **Amends:** [T05 — Watch, capture, reassembly and publication](../../local-topology.md#t05--watch-capture-reassembly-and-publication)

**Changes in folders that the index leaves out don't count.** Changes inside folders that are always excluded, such as `.git` and `node_modules`, are ignored as before.

Once a comparison with the disk has completed and covered every reported change, whether or not it published an index, the watcher can also ignore a change if every path it names lies inside a folder that this comparison left out because it is ignored, hidden or always excluded. The same holds inside a folder created since then, if the same ignore rules leave it out and the comparison walked its parent folder. The new folder itself still counts. An ignored change neither starts an indexing attempt nor stops one. Changes to the running Trellis program and to rules files keep their effect wherever these files are.

If Trellis can't be sure, the change counts. This includes:

- symbolic links and paths through them;
- the left-out folders themselves;
- a left-out folder under a different spelling, also if only upper and lower case differ.

A rename event that names only one path inside a left-out folder can be ignored: if the other end is elsewhere, it has its own event.

This rule stops applying, and only the always excluded folders are ignored as before, after a change to an ignore file outside the left-out folders, after a folder that the comparison walked is removed or renamed, after lost events, after a watcher error that counts, and after an index that somebody requested. It applies again after the next such comparison.

As before, each attempt compares all indexed files and inputs with the disk before it publishes. If the watcher ignores a change that does matter, the next comparison finds it. The regular one is due 60 s after the last completed one. Until then, answers don't warn about that change.
