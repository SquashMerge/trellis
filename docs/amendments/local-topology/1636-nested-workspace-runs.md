# Amendment (#1636): rust-analyzer runs on each proved nested Cargo workspace

- **Issue:** [#1636](https://github.com/SquashMerge/trellis/issues/1636); builds on [#1569](https://github.com/SquashMerge/trellis/issues/1569) slice 1
- **Owner ruling:** the owner approved building #1636 on 2026-12-10, and added that rust-analyzer's incremental updates must work for nested workspaces too, through the resident server per root, the watcher-triggered re-run and the delta import (recorded on [#1636](https://github.com/SquashMerge/trellis/issues/1636))
- **Date:** 2026-12-10
- **Ratification:** proposed, for ratification by the supervisor under the owner's amendment-ratification delegation (2026-11-08) and the owner's approval of 2026-12-10
- **Amends:** [T09 — Semantic producer orchestration (#21)](../../local-topology.md#t09--semantic-producer-orchestration-21)

rust-analyzer loads the workspace of the directory it runs in, so a run on the checkout's root
left every document of a nested Cargo workspace without semantic evidence. This amendment runs
it on each proved nested workspace root as well. It supersedes the line "no producer runs on a
nested workspace" of the [#1569 design note](../../design/1569-nested-workspace-apps.md) for
rust-analyzer. Other producers are unchanged.

**Which roots.** Each rust-analyzer run reads its captured revision's retained `Cargo.toml`
files through the #1569 proof ([nested roots are proved](../rules/1569-nested-workspace-roots.md)).
It plans each proved nested root that owns a Rust document and that no `path` entry of a
retained manifest outside it reaches, in path order, at most 16. A root an outside `path`
dependency reaches is loaded by the outer workspace's own analysis, so it is not run twice. A
document belongs to its deepest planned root. Nothing is executed to plan, which reads manifests
within a fixed work bound. The run record's `nestedRoots` names each root that was not planned
and why: `refused` (it overlaps another root, #1569), `capped`, `dependedOn` or `planFailed`.
Those roots' documents keep the state they had, `failed` in a full batch.

**A root is analysed alone.** Its run gets a worktree that holds only the captured files under
its directory, at their paths below it, and runs the batch command there with its own private
directories, its own target directory and its own build data (#1414). Its output is then a
function of its own captured files, the toolchain and the producer's settings: its **key**, the
SHA-256 of those. A `path` dependency that leaves the root does not resolve in that worktree;
that is a documented limit, the same for every way the root is emitted.

**One artifact, one publication.** A root's documents are rewritten to checkout paths, kept
only when the root owns them, and appended to the producer's own artifact. The batch keeps one
artifact and publishes the producer's whole contribution in one transaction, as before.

**Full and delta.** A full batch emits every planned root. A delta (#1416) inherits a root whose
key equals the key its base run recorded, and re-emits every document of any other root: those
documents are the delta's re-emitted documents, covered when the root's emission has them and
excluded `failed` when it does not. A root is emitted from the per-root output cache when its
key matches the cache's entry, else by its resident session, else by a one-shot run of the batch
command. The cache is disposable producer state: a missing or torn entry is a miss, and
admission validates what a hit supplies.

**The root workspace's server.** The root workspace's resident server receives a nested root's
documents among a step's `others`, where only an input of its own build scripts asks for a new
server, and a nested root's inputs never restart it. When the root workspace's documents equal
those its base run recorded and a planned root changed, the automatic run forms a delta of the
changed roots alone, without the root workspace's server, and every root workspace document is
inherited. A manifest change changes the revision's config hash, so that run is full (#1416 rule
3); only the changed root's session restarts.

**Sessions.** A nested root's resident session is its own server, with its own directory, build
data and failure back-off, under the producer's resident policy and approval. Each use is a
`full` request, the qualified emission equal to the batch command's. Only a delta that re-emits
the root starts a session; a full batch uses a live one. At most 2 nested sessions of a producer
are live: starting another asks the least recently used ready one to stop. The existing monitor
stops a session that is idle, over its memory bound or failed.

**Bounds.** Each nested process keeps the run's timeout and memory bound. The merged artifact
stays within the batch's artifact bound: a root that would cross it is `failed` with
`limit_exceeded`.

**Failure isolation.** A root that fails (its process, its output, a bound) is recorded `failed`
with its typed code, and its documents are `failed`; the root workspace's artifact is
unchanged. An import that refuses a batch carrying nested documents is retried once without
them, those roots `failed` with `import_refused`. Only the run's own state (a moved head, a busy
store, a cancel) ends the run.

**Unchanged.** The producer, its pin and qualification, the descriptor grammar, the wire, the
MCP tools and `toolVersion`. The `nestedRoots` field of `run.json` is CLI-visible state only.
