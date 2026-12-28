# Read-only Git status

> **Summary (not part of the contract).** How Trellis reads live Git branch, upstream, changed-file, and diff state for a selected checkout.
> - Git reads are strictly read-only and never run repository hooks, filters, credential helpers, or external diff tools.
> - Status and diffs are live Git observations, independent of the indexed snapshot, with a 5-second and 2 MiB cap.
> - Unavailable data reports an explicit unavailable state instead of guessed zeros.
> The rules below win.

Git status is a live, read-only observation of a selected checkout. It is not
semantic evidence and is not pinned by an index revision. Reads do not fetch,
stage, commit, refresh/write the Git index, run hooks, or execute repository-
configured filters, fsmonitor, credential helpers or diff programs.

## Reader

The reader uses exact-version-pinned `gix` 0.91.0 (gitoxide) with no network client
features, and `similar` 2.7.0 for text diffs. It uses built-in content conversions and
never configures external filter drivers. External filter registration and
transport/credential callbacks are not enabled. Custom filters, such as Git LFS, never
run. The reader can use the content recorded in the index without rereading a file if
its stat checks accept the index entry as current, including checking that the file's
modification time is older than the index. When it reads a working-tree file for
comparison or a diff, it applies built-in conversions only. An unedited Git LFS file can
therefore show as modified, for example right after checkout or after its modification
time changes. Repositories using Git's `reftable` reference backend return
`invalid_repository`.

A hidden Trellis child performs synchronous library reads. The parent enforces a
5-second deadline and a 2MiB complete JSON response budget, matching the existing
live-source response budget. It kills and reaps the child on timeout; dropping a
request must not leave Git work running. Each checkout-list row first reads
HEAD/upstream in its own bounded child, then measures the working-tree count in a
separate bounded child. Each child has its own 5-second deadline and 2MiB response
budget; a slow count cannot discard the measured HEAD/upstream or consume a later
row's budget. A count is used only if its HEAD/upstream matches the first read.
The complete checkout-list response also has a 2MiB serialization cap; an oversized
list fails with HTTP 413 rather than dropping rows. Expected Git-read failures in selected
status/diff replies use HTTP 200 with tagged unavailable state. No database,
index writer, persistent cache or polling owner is involved.

## Browser API

- `GET /api/checkouts` includes a lightweight `git` summary in every row, with
  a measured changed-file count but no changed-path or hunk arrays.
- `GET /api/checkouts/{rootKey}/git` returns a summary and changed paths.
- `GET /api/checkouts/{rootKey}/git/diff?path=...` returns one changed file's hunks.

These routes retain the existing Bearer, Host, Origin and CSP boundary. The selected
root is checked before and after the live read. The repository workdir must resolve to
that selected root; `core.worktree` cannot redirect reads elsewhere. The same workdir
check applies when opening a submodule. The reader can use Git metadata outside the
checkout, including linked-worktree metadata, object alternates, configuration includes,
and configured ignore and attribute files. Git reads do not require a ready semantic
index and do not activate an index runtime just to inspect Git. Malformed paths are
caller errors. A diff is not an arbitrary file-read endpoint: the requested path must
belong to the measured changed set.

A summary is tagged `available` or `unavailable`. Available summaries identify a
branch or detached HEAD, full and short commit, an optional upstream with
ahead/behind counts, and `workingTree`. Upstream counts use only existing
remote-tracking refs and are labelled **as of last fetch**. No upstream is not zero
ahead/behind. `workingTree` is independently tagged:

- `{ "state": "available", "changedFiles": N }` is the complete measured count,
  including an explicit zero for a clean checkout.
- `{ "state": "unavailable", "reason": GitReason }` means the change set could not
  be measured; it never substitutes zero. The checkout-list summary retains the
  independently measured HEAD/upstream, including when the count child times out,
  exceeds its response budget, or encounters a conflicted index. If HEAD/upstream
  changes between the two reads, the count is unavailable with `git_changed`.

HEAD/upstream failures use outer `unavailable` with a closed reason
code, never a guessed branch. Selected status/diff failures remain all-or-nothing:
outer `git` unavailable and no changes/file. Successful selected status/diff replies
carry the same complete `workingTree.changedFiles` count, not just the selected
file's count. Separate requests are fresh observations, so edits between them can
change the count.

## Change semantics

Changes are the net difference from HEAD to the working tree, including staged and
unstaged changes. Ordinary untracked files count as added; ignored files are excluded.
Git can leave a tracked file out of the working tree on purpose, with a `skip-worktree`
mark or a sparse checkout. For such an absent file, the reader compares the content and
mode in the index with HEAD, so staged changes still count. If the file is present, the
working tree is compared as usual. The summary count uses this same complete changed-set
classification, not staged plus unstaged totals: each changed path counts once, a rename
counts once, and a staged change undone in the working tree counts zero. Paths have
modified, added, deleted or renamed status; a rename carries its previous path. A
submodule is reported as one nontext gitlink change, never as nested changed paths. The
reader may read the submodule's own checkout to decide whether it changed, subject to
the submodule's `ignore` setting. Under that setting, a submodule with conflicts, or
with no commit on its current branch, counts as changed. If a submodule that has to be
read can't be read, the parent's change set is unavailable. The rules for reading the
selected checkout and the child deadline also apply to the submodule. An untracked
nested repository, which Git reports as one `dir/` entry, is likewise one added nontext
change at `dir`, never nested paths (#976). A conflicted index in the selected checkout
makes its change set unavailable. Unsupported or unreadable repository state needed to
complete a read also results in a typed unavailable answer.

Paths are lossless UTF-8 or the read fails explicitly; absolute/traversing paths and
path spellings unsupported by the checkout-bound reader are refused. Structured hunks
retain exact line text and line terminators. Binary files explicitly have no textual
hunks. Output over the response budget is rejected as a whole, never silently clipped.
The search for a text diff has its own time limit, shorter than the read deadline. When
it is reached, the hunks can be larger than necessary, and can differ between two reads
of the same files. They still cover the whole change, with exact line text and
terminators. If an object needed for either side of a file diff is missing, the diff is
unavailable with `invalid_repository`. A missing index object needed for built-in
line-ending conversion also makes the read unavailable with `invalid_repository`. A
changed HEAD during a read is `git_changed`; later reads are fresh observations, not a
promise of an atomic working-tree snapshot across requests.

The checkout list and existing Viewer header show the measured branch or detached
commit, upstream counts and last-fetch label, or **Git unavailable**. Cold or broken
semantic indexes do not erase independently measured Git state. This slice does
not add a Files layout, stage/commit/fetch actions, or remote-machine access.

## Verification

Tests cover upstream counts, detached HEAD, no upstream, non-Git roots, linked
worktrees, renames, deleted files, independent count response/deadline failures,
changed HEAD/upstream between reads, slow checkout counts among several rows, and
configured program sentinels. The sentinel fixture defines hooks, fsmonitor, credentials and filters;
none may execute. Index bytes and metadata must remain unchanged by the read.
Route tests retain selected-root admission and authentication. UI tests cover cold
indexes, checkout changes and unavailable state without retaining stale branches.
