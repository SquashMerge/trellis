---
name: evidence-freshness
description: Interpret the freshness fields in Trellis MCP answers (fresh, possiblyStale, stale, catchingUp, partial) and decide what they allow you to conclude. Use whenever a Trellis answer is behind your edits, incomplete, or mixes syntax and semantic evidence.
---

# Evidence freshness in Trellis answers

Trellis answers from a published, validated snapshot of the checkout, named by
`evidenceBasis` (`indexGeneration`, `indexRevision`), never from the live disk. It has two
kinds of evidence:

- **Syntax** (`evidenceTier:"syntax"`): measured from the source text. Declarations,
  find and search hits are always syntax. A syntax call's target is a name match.
- **Semantic** (`evidenceTier:"semantic"`): a call or type target resolved by an imported
  producer (rust-analyzer, scip-typescript, pyrefly, scip-java) for a matching
  version of the code.

## The states

| Field and value | Meaning | You may conclude | You may not conclude |
| --- | --- | --- | --- |
| `freshness:"fresh"` | Semantic evidence imported for the current version of this file and its surroundings. | The binding names the real target at this snapshot. | That calls without a binding do not exist. |
| `freshness:"possiblyStale"` | The file did not change since the import, but another file the same producer covers, a manifest or project config did. | The binding was right at import and is probably still right. The rules check accepts it. | That it is still right: the call graph does not expand through it, and `semantic.available` is false for the language. |
| `freshness:"stale"` | The file changed since the import. | Nothing from the old binding. | Anything; its calls fall back to syntax (`boundaryReason:"missingEvidence"`). |
| `freshness:"unavailable"` | No producer is selected for the language. | Only syntax facts. | Any call target; they are name matches. |
| `catchingUp:true` (envelope) | The index is behind the disk: startup reconciliation, watcher work or queued requests. The answer reads the last published snapshot. | The answer is coherent for its `evidenceBasis`. | That it reflects edits just made, including yours: a new declaration may be missing and a deleted caller may still appear. |
| `semanticStatus` state `catchingUp` | Semantic evidence for that language is being refreshed (retained input being finished, or an automatic re-run scheduled or running). | Retry later for fresh bindings. | That a missing binding means no target. |
| `semanticStatus` state `needsReimport` | Nothing will refresh it until a producer runs again. | Evidence stays old until the user re-runs the producer. | That waiting will help. |
| `semanticStatus` state `residentFallback` | rust-analyzer ran without its resident server, which alone records the calls and references that macros write. The `reason` names the cause. | The listed evidence is valid; `trellis producer status` has the details. | That a macro does not call or use something. |
| `partial:true` | Some evidence is known to be missing (cut-off lists, incomplete coverage, boundary calls). The rules tools always say `partial:true`. | The returned items are valid. | That an item missing from the answer does not exist. |
| `completeness.status:"complete"` | Call answers only: every site found is bound, nothing was cut, and no unmeasured source in the searched scope could hold another site. | The relation is whole, apart from its `limits`. | Sites of the kinds in `limits` (aliases, function values, dynamic dispatch and so on). |
| `truncated:true` | A limit or the response size cut the list (`truncationReason`). | There are more items. | That the shown items are all of them; raise `limit` or page with `offset`. |

The per-language view in `trellis_workspace_describe` (`languages[].semantic`) reports
`available` and the worst `freshness` among the language's covered files. `available` is
true only when that is `fresh`. Its `documentStatus` counts documents that are
`olderBasis`, `catchingUp` or `needsReimport`. `indexState` other than `ready` means the
first or next snapshot is still being built; evidence tools answer `index_not_ready` until
one exists.

## What to do

- **After your own edits,** expect `catchingUp:true` for a moment, then `possiblyStale`
  semantic evidence in that language until a producer re-runs. Read the changed code with
  your own file tools rather than from Trellis until the index catches up.
- **To get fresh semantic evidence,** the user runs `trellis producer plan` then
  `trellis producer run` for that producer, or enables automatic re-runs in
  `.trellis/producers.toml`. Do not run producers yourself unless asked; a Rust run executes
  the repository's build scripts.
- **Pin a multi-step investigation** with `expectedBasis` set to the first answer's
  `evidenceBasis`. `revision_conflict` means a new snapshot was published; start again from
  the new basis instead of mixing answers from two snapshots.
- **Report the gaps.** When a conclusion rests on `possiblyStale`, syntax-only or partial
  evidence, say so instead of presenting it as proven.
