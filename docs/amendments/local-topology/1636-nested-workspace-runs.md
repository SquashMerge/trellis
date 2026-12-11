# Amendment (#1636): rust-analyzer runs on each proved nested Cargo workspace

- **Issue:** [#1636](https://github.com/SquashMerge/trellis/issues/1636); builds on [#1569](https://github.com/SquashMerge/trellis/issues/1569) slice 1
- **Owner ruling:** the owner approved building #1636 on 2026-12-10, and added that rust-analyzer's incremental updates must work for nested workspaces too, through the resident server per root, the watcher-triggered re-run and the delta import (recorded on [#1636](https://github.com/SquashMerge/trellis/issues/1636))
- **Date:** 2026-12-10
- **Ratification:** Ratified by the supervisor on 2026-12-11 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-10 approval of #1636, including the owner's requirement that incremental (resident) updates work for nested workspaces. Text cleared by Prime at 7547fda4 (PR #1643)
- **Amends:** [T09 — Semantic producer orchestration (#21)](../../local-topology.md#t09--semantic-producer-orchestration-21)

rust-analyzer loads the workspace of the directory it runs in, so a run on the checkout's root
left every document of a nested Cargo workspace without semantic evidence. This amendment runs
it on each proved nested workspace root as well. It supersedes the line "no producer runs on a
nested workspace" of the [#1569 design note](../../design/1569-nested-workspace-apps.md) for
rust-analyzer. Other producers are unchanged.

**Which roots.** Each rust-analyzer run reads its captured revision's retained `Cargo.toml`
files through the #1569 proof ([nested roots are proved](../rules/1569-nested-workspace-roots.md)).
It plans each proved nested root that owns a Rust document, in path order, at most 16. A root
that a `path` entry of a retained manifest outside it names still runs: one named package is no
proof that another analysis loads the rest of its workspace. Such a root is **named outside**,
which only keeps its edits visible to the checkout root's analysis (below). A
document belongs to its deepest planned root. Nothing is executed to plan. One plan charges every
manifest byte, `path` entry and ancestor step (of the entries' targets, and of every document
and input) to one fixed work bound, before the cap applies; past it the run plans nothing
(`planFailed (bounded_work: <stage>)`), walks nothing more, and every document stays the root
workspace's. The run record's `nestedRoots` names each root that was not planned
and why: `refused` (it overlaps another root, #1569), `capped` or `planFailed`.
Those roots' documents keep the state they had, `failed` in a full batch.

**A root is analysed alone.** Its run gets a worktree that holds only the captured files under
its directory, at their paths below it, and runs the batch command there with its own private
directories, its own target directory and its own build data (#1414). Its output is then a
function of its own captured files, the toolchain and the producer's settings: its **key**, the
SHA-256 of those. A `path` dependency that leaves the root does not resolve in that worktree;
that is a documented limit, the same for every way the root is emitted.

**One artifact, one publication.** A root's documents are rewritten to checkout paths, kept
only when the root owns them, and appended to the producer's own artifact. A planned root's
documents come from its own analysis only: a copy the producer's own artifact holds (a
checkout-root crate that loads a nested crate by path) is dropped, and the checkout root's
re-emitted documents never include them. The batch keeps one
artifact and publishes the producer's whole contribution in one transaction, as before.

**Full and delta.** A full batch emits every planned root. A delta (#1416) inherits a root whose
key equals the key its base run recorded, and re-emits every document of any other root: those
documents are the delta's re-emitted documents, covered when the root's emission has them and
excluded `failed` when it does not. A root is emitted from the per-root output cache when its
key matches the cache's entry, else by its resident session, else by a one-shot run of the batch
command. The cache is disposable producer state: a missing or torn entry is a miss, and
admission validates what a hit supplies.

**The root workspace's server.** The root workspace's resident server receives the documents
of a nested root that is not named outside among a step's `others`, where only an input of its
own build scripts asks for a new server; a named root's documents reach it as usual, so its own
dependents are re-emitted. The inputs of a root that is not named outside never restart it; a
named root's manifests and lockfile count as the root server's own inputs, so a change to them
restarts it. When the root workspace's documents equal
those its base run recorded and only planned roots that are not named outside changed, the
automatic run forms a delta of the changed roots alone, and every root workspace document is
inherited. It first asks the root
workspace's live server whether a path of the step is an input of its own build scripts or proc
macros: a `delta` from a revision the driver is not at, which it answers `reload` or
`stateMismatch` and applies nothing. On `reload`, a server that is not live, or any other
answer, the run takes its usual path through the root server, which restarts for its inputs. A manifest change changes the revision's config hash, so that run is full (#1416 rule
3); only the changed root's session restarts.

**Sessions.** A nested root's resident session is its own server, with its own directory, build
data and failure back-off, under the producer's resident policy and approval. Each use is a
`full` request, the qualified emission equal to the batch command's. Only a delta that re-emits
the root starts a session; a full batch uses a live one. At most 2 nested sessions of a producer
have a server, counted from launch to confirmed teardown. Starting another waits while a
sibling's stop is under way; otherwise it asks the least recently used ready one to stop and
waits for the owner's record of that stop before it launches. The existing monitor
stops a session that is idle, over its memory bound or failed.

**Bounds.** Each nested process keeps the run's timeout and memory bound. Every nested artifact is read
through the bound itself. The merged artifact, a nested-only artifact's metadata included,
stays within the batch's artifact bound, counted as the batch keeps it (the producer's own
copies of nested documents are dropped and not counted): a root that would cross it is `failed` with
`limit_exceeded`.

**Failure isolation.** A root that fails (its process, its output, a bound) is recorded `failed`
with its typed code, and its documents are `failed`; the root workspace's artifact is
unchanged. A batch carrying nested documents that is refused while it is written,
preflighted or imported is written again once without them, on the same delta base and with the
same re-emitted documents, so those are `failed` (`batch_refused` or `import_refused`) and the
root workspace's evidence, emitted or inherited, still publishes. A nested-only delta keeps its
metadata, so its retry is a metadata-only artifact. The refused request is retired before the
retry, so a retry that fails ends the run with its own terminal record. The run's own state (a moved head,
contention, a cancel, an enqueue whose outcome is unknown) keeps its existing outcome.

**Unchanged.** The producer, its pin and qualification, the descriptor grammar, the wire, the
MCP tools and `toolVersion`. The `nestedRoots` field of `run.json` is CLI-visible state only.
