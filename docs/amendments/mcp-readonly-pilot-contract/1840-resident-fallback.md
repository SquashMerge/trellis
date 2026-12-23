# Amendment (#1840): say when the resident rust-analyzer server was lost

- **Issue:** [#1840](https://github.com/SquashMerge/trellis/issues/1840)
- **Owner ruling:** Trellis says clearly when the calls that macros write are missing because rust-analyzer fell back (owner, 2026-12-23). The supervisor set the scope under the owner's delegation: only after a fallback, not for a manual run, an imported artifact or `resident = false` ([decisions on #1840](https://github.com/SquashMerge/trellis/issues/1840#issuecomment-7982024722))
- **Date:** 2026-12-23
- **Ratification:** Ratified by the supervisor on 2026-12-23 ([#1840](https://github.com/SquashMerge/trellis/issues/1840#issuecomment-7982024722)) under the owner's amendment-ratification delegation (2026-11-08)
- **Amends:** [#660 semanticStatus on evidence answers](../../mcp-readonly-pilot-contract.md#amendment-660-semanticstatus-on-evidence-answers), [Generated batches](../../semantic-evidence/contract-v1.md#generated-batches-21-amendment-owner-ruling-2026-10-30-21)

Only rust-analyzer's resident server records the calls and references that macros write (#1690).
When an automatic run can't use it, the run publishes its batch command's output. That evidence
is valid and `fresh`, but it has none of them.

## The batch records the fallback

`generation` has one optional key, `residentFallback`. An automatic rust-analyzer run writes it
when `resident = true` applied and the run published its batch command's output instead. It is
one of:

| `residentFallback` | Cause |
|---|---|
| `memoryLimit` | Trellis stopped the server at its memory bound |
| `startFailed` | the server did not start, or was not ready in time |
| `useFailed` | the server started, but the use failed |
| `backoff` | a server that failed in an earlier run may not start again yet |
| `gated` | the battery or load gate held the start back |
| `noDriver` | no driver is installed, or the installed one is not qualified |
| `unavailable` | another use held the server, or it was closing |

- The key is absent in every other case: a run that used the server, a manual run, an imported
  artifact, `resident = false` and every other producer. An `ownerPickup` batch with the key is
  refused.
- It describes the run of the workspace itself. A nested Cargo workspace whose own session fell
  back is not recorded.
- `formatVersion` stays 1 and the index schema is unchanged. A descriptor without the key is
  valid and means that no fallback is known.

## `semanticStatus`

- **A third `state`, `residentFallback`.** A language has it when its selected batch records
  `residentFallback`. It is read from the selected snapshot, never from
  `.trellis/producers.toml` or a run record.
- **`reason`** is `calls and references written by macros may be missing: rust-analyzer's
  resident server <cause>`, on one line. The cause comes from this list, never from error text:
  `stopped (memory limit)`, `did not start`, `failed during the run`, `was waiting to restart
  after a failure`, `was held back (battery or load)`, `has no usable driver`, `was not
  available`.
- **One item per language.** `catchingUp` and `needsReimport` come first. `residentFallback` is
  reported only when neither applies.
- **When it ends.** It goes when a later batch replaces the selected one.
- **What it does not change.** It changes no evidence, coverage, freshness, completeness,
  `partial` or boundary meaning.
- **`trellis_workspace_describe`** is unchanged and doesn't report it.
- **`trellis_references`** has no `semanticStatus`, so its answers don't show the loss.

The run's own record (`producer status`) has the details, such as the memory bound that was
reached and [the option that raises it](../local-topology/1840-producer-memory-default.md).

## Catalog

The `state` enum of the output schemas adds `residentFallback`. `toolVersion` is **79**
(previously 78).
