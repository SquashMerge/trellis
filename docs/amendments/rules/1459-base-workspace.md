# Amendment (#1459): the rules diff against another worktree

- **Issue:** [#1459](https://github.com/SquashMerge/trellis/issues/1459)
- **Owner ruling:** `trellis rules diff --base-workspace <path>` makes the base side another Git worktree, indexed by the same daemon at its own commit; each side is evaluated under its own `.trellis/rules.toml`, read once per side; each worktree is a normal checkout to the daemon, with no special retention; an MCP argument only if useful (owner, 2026-12-01; recorded on [#1459](https://github.com/SquashMerge/trellis/issues/1459))
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements #1459 as filed (the owner's 2026-12-01 follow-up to #1373) and follows #1373's ratified diff rules.
- **Amends:** [Inputs](1373-rules-diff.md#inputs), [Answer](1373-rules-diff.md#answer)

The [#1373 rules diff](1373-rules-diff.md) compares two retained revisions of one checkout.
That serves per-turn baselines, but not a diff between arbitrary commits, which CI and
refactoring pull requests need. A diff may instead take its base from another worktree.

## Inputs

```sh
trellis rules diff --format json --workspace /absolute/checkout --base-workspace /other/worktree [--pin GENERATION:REVISION] [--path GLOB]...
```

`--base-workspace` replaces `--base`; giving both is a usage error. The base side is the
admitted head of the named worktree's own index, and the later side is the checkout's head,
or its `--pin`, as before. Each side is evaluated as `rules check` evaluates that revision,
under its own worktree's `.trellis/rules.toml`, read once. A rules edit between the two
worktrees is therefore part of the difference: a pair the head's file newly excepts is
`fixed` (its `head` side says `excepted:true`), and a pair it newly forbids is `new`.
Identity, classification and the evidence conditions are #1373's unchanged; `paths` select
the same sources on both sides.
*Amended by [#1908: a declaration rule's instances pair across worktrees](1908-declarations-across-worktrees.md): a declaration is identified by its place in the file, not by its SID.*

The base worktree is a normal checkout to the daemon. It is resolved, attached and activated
as an MCP `workspace` selection is (#839), so a worktree the daemon has not seen before is
registered and indexed, its first index waited for as a CLI read waits for one (#842), and
its index kept and released as any checkout's. There is no retention hold. The daemon
follows nothing outside what it would index for that checkout: the path must be absolute (the
CLI resolves a relative one against its directory, without following a final symlink).
Refusals are typed, and none returns a partial answer:

- `base_workspace_not_found`: nothing exists at the path.
- `base_workspace_not_checkout`: the path is not a directory; its final component is a
  symlink, however it is spelled (`alias`, `alias/` or `alias/.`, both in the CLI and in the
  daemon); it has a `..` component; or Git proves it is not the root of a worktree: its whole
  error is the one line `fatal: not a git repository…`, or its top level is another
  directory.
- `base_workspace_is_head`: the path resolves to the checkout being diffed.
- `base_workspace_unavailable`: its index cannot answer, with the cause: its first index did
  not publish within the wait (`index_not_ready`), its recovery is blocked, the Git probe did
  not finish (with every output it is read through) within its 750 ms, or failed any other
  way, such as on a bad config line, or it could not be selected within the
  request's wait (the selection's reason, such as `checkout_capacity`).
  Activation contention that outlasts the wait stays the typed `storage_busy`.

The base's rules file fails as the head's does: a missing file is
`rules_not_found: base workspace`, and an invalid one is the located `invalid_rules`
diagnostic, whose reply also carries `baseWorkspace`, the base worktree's root.

Both sides' admitted reads are held until the reply is built, and each is fenced by its
final checks before it is sent, a located diagnostic as much as an answer. A base worktree
replaced or moved after its read was admitted fails the diff with the typed selection
error, such as `identity_changed`, and nothing from that read is returned.

There is no MCP argument: `trellis_rules_diff`, its schema and `toolVersion` are unchanged.

## Answer

The answer is #1373's, with these differences when the base is another worktree:

- `baseWorkspace:{root:string,rulesFile:ConfigDescriptor}` is added: the base worktree's
  root and the rules file its side was evaluated under. `rulesFile` stays the head's.
- `base` is the base worktree's pin, in its own index's generation.
- Every `nextCall` names its side's worktree as `workspace`, beside its side's pin, so the
  hint explains the row in the index it came from.
  *Amended by [#1744: usage text for Explore, search and show](../mcp-readonly-pilot-contract/1744-usage-text.md): the call is `trellis_explore` on the rule, and a later side older than its checkout's head has none.*
- The first `limitations` entry says that each worktree's revision is evaluated under its own
  rules file.
  *Amended by [#1908: a declaration rule's instances pair across worktrees](1908-declarations-across-worktrees.md): it also says how a declaration-rule instance is compared.*
