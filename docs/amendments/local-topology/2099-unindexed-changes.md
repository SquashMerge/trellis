# Amendment (#2099): changes that can't affect the index

- **Issue:** [#2099](https://github.com/SquashMerge/trellis/issues/2099)
- **Owner ruling:** none yet; the owner has not seen this text
- **Date:** 2026-12-30
- **Ratification:** proposed, for the owner's approval
- **Amends:** [T05 — Watch, capture, reassembly and publication](../../local-topology.md#t05--watch-capture-reassembly-and-publication)

**Changes that can't affect the index don't count.** Once a comparison with the disk has completed and covered every reported change, whether or not it published an index, the watcher can ignore a change if every path it names is one of these:

- a path inside a folder that this comparison left out because it is ignored, hidden or always excluded;
- an existing regular file in a folder that this comparison walked, if only its content or metadata changed and it is neither a source file nor an input of the index.

Such a change neither starts an indexing attempt nor stops one. Changes to the running Trellis program and to rules files keep their effect wherever these files are.

If Trellis can't be sure, the change counts. This includes symbolic links, the left-out folders themselves, and new, removed and renamed files or folders outside them. After a change to an ignore file outside the left-out folders, after lost events and after a watcher error that counts, every change counts until the next such comparison has completed.

As before, each attempt compares all indexed files and inputs with the disk before it publishes. If the watcher ignores a change that does matter, the next comparison finds it. The regular one is due 60 s after the last completed one. Until then, answers don't warn about that change.
