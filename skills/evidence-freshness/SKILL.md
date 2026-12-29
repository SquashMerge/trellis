---
name: evidence-freshness
description: Interpret the freshness fields in Trellis MCP answers (fresh, possiblyStale, stale, catchingUp, partial) and the status of a list of calls (complete, listed, gaps), and decide what they allow you to conclude. Use whenever a Trellis answer is behind your edits, incomplete, or mixes syntax and semantic evidence.
---

# Evidence freshness in Trellis answers

Trellis answers from a published, validated snapshot of the checkout, named by
`basis` (`evidenceBasis` from `trellis_search`; it holds `indexGeneration` and
`indexRevision`), never from the live disk. It has two
kinds of evidence:

- **Syntax** (`evidenceTier:"syntax"`): measured from the source text. Declarations
  and search hits are always syntax. A syntax call's target is a name match.
- **Semantic** (`evidenceTier:"semantic"`): a call or type target resolved by an imported
  producer (rust-analyzer, scip-typescript, pyrefly, scip-java) for a matching
  version of the code.

## The states

By default `trellis_explore` leaves out what has nothing to report: a missing `freshness` is
`fresh`, and a missing `partial` or `catchingUp` is `false`. Apply the section's
`meta.defaults` first: a field it holds has that value in every row that leaves it out.

| Field and value | Meaning | You may conclude | You may not conclude |
| --- | --- | --- | --- |
| `freshness:"fresh"` | Semantic evidence imported for the current version of this file and its surroundings. | The binding names the real target at this snapshot. | That calls without a binding do not exist. |
| `freshness:"possiblyStale"` | The file did not change since the import, but another file the same producer covers, a manifest or project config did. | What the binding named at import. The rules checker accepts it. | That it still names the same declaration: after an edit it may belong to a different one with the same syntax ID. It proves no call, and `semantic.available` is false for the language. |
| `freshness:"stale"` | The file changed since the import. | Nothing from the old binding. | Anything; its calls fall back to syntax (`boundaryReason:"missingEvidence"`). |
| `freshness:"unavailable"` | No producer is selected for the language. | Only syntax facts. | Any call target; they are name matches. |
| `catchingUp:true` (envelope) | Work is waiting, so the index may be behind the disk: startup reconciliation, watcher work or queued requests. It can also be import work alone. The answer reads the last published snapshot. | The answer is coherent for its `basis`. | That it reflects edits just made, including yours: a new declaration may be missing and a deleted caller may still appear. |
| `editsNotIndexed` (warning of `trellis_explore`) | Files on disk may be newer than the index this answer read: a reported change, the first comparison with the disk after a start, or a comparison that has to be repeated is still waiting. | Ask again later, or read the files you changed yourself. | Which file changed. Without the warning, that no change is missing. |
| `semanticStatus` state `catchingUp` | Semantic evidence for that language is being refreshed (retained input being finished, or an automatic re-run scheduled or running). | Retry later for fresh bindings. | That a missing binding means no target. |
| `semanticStatus` state `needsReimport` | Nothing will refresh it until a producer runs again. | Evidence stays old until the user re-runs the producer. | That waiting will help. |
| `semanticStatus` state `residentFallback` | rust-analyzer ran without its resident server, which alone records the calls and references that macros write. The `reason` names the cause. | The listed evidence is valid; `trellis producer status` has the details. | That a macro does not call or use something. |
| `partial:true` | Evidence is incomplete, or the answer was shortened. Rules, endpoints and metrics sections nearly always say it, because their evidence is structural. A full list of calls can say it even when its status is `complete`; a compact one uses its status and `page.nextOffset` instead. | The returned items are valid. | That an item missing from the answer does not exist. |
| `completeness.status:"complete"` | Callers and callees: Trellis found no gap in the source it searched, and every call in the list is proved. It covers the whole list, even while more pages follow. | The list of native calls is whole across its pages, apart from its `limits`. | Calls in files that `paths` left out, calls of the kinds in `limits` (aliases, function values, dynamic dispatch and so on), or which implementation of a trait or interface method runs. |
| `completeness.status:"listed"` | Callers and callees: nothing that Trellis checked forces `gaps`, but something is still open. `reasons` names it. | Callers: the measured calls with this name in the searched files are listed, or were left out with proof. Callees: the measured calls in the function are listed; for an endpoint, those in the observed part of its handler. | That every listed call has a proved target, that a macro or an include hides no call, or, for an endpoint, that this is its handler. |
| `completeness.status:"gaps"` | Callers and callees: calls may be missing, no file was searched, or this page wasn't checked against the earlier ones. `reasons` says why. | You have the returned calls, each with its own evidence. A name match alone doesn't prove its target. | That a call missing from the list does not exist. |
| `truncated:true` | The answer left out rows or shortened a field (`truncationReason`). | `page.nextOffset` says whether there is more to page. | That the shown items are all of them. |

The `language` rows of `trellis_explore` on `target:"."`, `kind:"workspace"` have a
`semantic` field each. It reports `available` and the worst `freshness` among the language's
covered files. `available` is
true only when that is `fresh`. Its `documentStatus` counts documents that are
`olderBasis`, `catchingUp` or `needsReimport`. `indexState` other than `ready` means the
first or next snapshot is still being built; evidence tools answer `index_not_ready` until
one exists.

## What to do

- **After your own edits,** expect `catchingUp:true` for a moment, then `possiblyStale`
  semantic evidence in that language until a producer re-runs. Read the changed code with
  your own file tools rather than from Trellis until the index catches up. `callers` keeps most
  calls and uses in unchanged files: `boundBefore` counts the calls that older evidence had
  resolved directly. None of them is proof, and they may belong to a different declaration with
  the same syntax ID. Uses can also be missing from unchanged files.
- **To get fresh semantic evidence,** the user runs `trellis producer plan` then
  `trellis producer run` for that producer, or enables automatic re-runs in
  `.trellis/producers.toml`. Do not run producers yourself unless asked; a Rust run executes
  the repository's build scripts.
- **Pin a multi-step investigation** with `expectedBasis` set to the first answer's
  `basis`. `revision_conflict` means a new snapshot was published; start again from
  the new basis instead of mixing answers from two snapshots.
- **Report the gaps.** When a conclusion rests on `possiblyStale`, syntax-only or partial
  evidence, say so instead of presenting it as proven.
