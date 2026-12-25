# Amendment (#1571): whole-catalog wording follows `tools/list`

- **Issue:** [#1571](https://github.com/SquashMerge/trellis/issues/1571)
- **Owner ruling:** none; supervisor ruling on [#1571](https://github.com/SquashMerge/trellis/issues/1571#issuecomment-7503911104) (2026-12-08): pointer-only backlinks, and whole-catalog statements read as the catalog `tools/list` returns
- **Date:** 2026-12-08
- **Ratification:** Ratified by the supervisor on 2026-12-08 under the owner's amendment-ratification delegation (2026-11-08): a wording correction to the contract that changes no behaviour, per the supervisor's #1571 ruling. Text reviewed at 803f5490 (PR #1604)
- **Amends:** [Opening cached-index evidence rule](../../mcp-readonly-pilot-contract.md#mcp-read-only-pilot-first-release-wire-contract), [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport), [Shared schema and limits](../../mcp-readonly-pilot-contract.md#shared-schema-and-limits), [Hand-reviewed contract checks](../../mcp-readonly-pilot-contract.md#hand-reviewed-contract-checks-not-executed-tests)

## Whole-catalog scope

The whole-catalog rules below refer to **the catalog `tools/list` returns**.
The count wording changes; membership, order, tool behavior, schemas, frame
budgets, and `toolVersion` do not. Existing tool-specific amendments still apply.

| Contract location and original statement | Classification and reading |
| --- | --- |
| Opening evidence paragraph, “All code evidence in the twelve tools and proposal prompt” | Normative. The cached-index evidence rule covers every tool returned by `tools/list` and the proposal prompt. The [#1376 patch input](1376-proposed-diff.md) still overlays caller-supplied text on a pinned revision without reading live source files. The existing rules-configuration provisions, including [`trellis_rules_for`'s use of live configuration and stored language and role](1376-rules-for.md#the-tool), still apply. |
| Protocol, negotiation and transport, “In modern mode,” `tools:[<twelve catalog entries>]` | Normative. `tools` contains the complete ordered catalog. Modern metadata and result fields are unchanged. |
| Same paragraph, “after legacy initialization,” `tools:[<twelve catalog entries>]` | Normative. `tools` contains the same complete ordered catalog in the legacy result shape. |
| Same paragraph, “Both list twelve entries in catalog order” | Normative. Both modes list the entire catalog in order, without pagination or a next cursor. The cursor error is unchanged. |
| Shared schema and limits, “Workspace selection applies to the twelve tool calls” | Normative. Workspace selection applies to calls to every listed tool. Discovery and listing stay workspace-independent; the proposal prompt uses the launch checkout. |
| Same paragraph, “All twelve flat input schemas retain `additionalProperties:false`” | Normative. Every listed tool's flat input schema retains `additionalProperties:false`. |
| Hand-reviewed contract checks, **W6 protocol fixture transcripts**, modern sequence, “plus twelve ordered entries” | Illustrative whole-catalog reference. When applying the example to a current listing, use the complete ordered catalog returned by `tools/list`. The named sequence remains the historical review fixture, not an executed transcript or coverage of later tools. |
| Hand-reviewed contract checks, **W8 selection and prior-head checks**, “each of the twelve known tools” | Illustrative whole-catalog reference. The workspace-selection example applies to each tool returned by `tools/list`, with the same selection and prior-head rules. |

## Historical records and subsets

These are the remaining occurrences of “twelve” in the original contract:

| Contract location and original statement | Classification and treatment |
| --- | --- |
| [Amendment #839](../../mcp-readonly-pilot-contract.md#amendment-839-workspace-selects-any-local-git-checkout), **Catalog**, “Removing the enum value from the twelve output schemas” | Historical measurement of the `different_repository` enum removal at `toolVersion` 19: retain the measured schema count, 276-byte reduction, and the 243,382-byte frame versus 243,658 bytes at version 18. The preceding **Removed** bullet already applies to every tool's output schema; later tools follow their accepted schemas. |
| [Amendment #836](../../mcp-readonly-pilot-contract.md#amendment-836-catalog-compaction), **Checks**, “compacted failure schemas of all twelve tools accept exactly the failures the earlier shapes accepted” | Historical equivalence check over the catalog returned at `toolVersion` 20 and 21. The claim and size measurements stay with those versions. [#864](../../mcp-readonly-pilot-contract.md#amendment-864-one-failure-schema-per-tool) supersedes the failure-schema check where they differ; later tools acquire no pre-compaction schemas by this amendment. |

“The original six tools” in the opening **Status** paragraph (“retain their
meanings”) and the following evidence paragraph (“retain their cached-only
behavior”) is a historical subset. In **Protocol, negotiation and transport**,
“For the original six tools, counts are” specifies summary counts for describe,
find, declaration, outgoing calls, incoming calls, and read source. That subset
also stays: search and call graph have separate summary clauses.

## Catalog validation

The ordered names in [`SPECS`](../../../src/mcp/tools.rs) match `NAMES` in
[`src/mcp/catalog.rs`](../../../src/mcp/catalog.rs) and the
[catalog fixture](../../../tests/fixtures/mcp/default-catalog.json). Both list shapes
use the same `entries()`. Each `SPECS` entry accepts `workspace`, and each
fixture input schema has `additionalProperties:false`. The older order in the
opening paragraph is a prefix. The W6 example extends that prefix with
[`trellis_show` (#818)](../../mcp-readonly-pilot-contract.md#amendment-818-trellis_show-takes-the-users-viewers-to-a-target).
The current listing continues after that example, in this order:

- [`trellis_endpoints` (#851)](../../mcp-readonly-pilot-contract.md#amendment-851-apps-in-describe-an-app-filter-and-trellis_endpoints)
- [`trellis_rules_diff` (#1373)](1373-rules-diff.md)
- [`trellis_rules_for` (#1376)](1376-rules-for.md#the-tool)

Subsequent amendments checked against that order:

- [#1273](1273-resource-destinations.md), [#944](944-compact-call-lists.md),
  [#1270](1270-rules-for-path-selectors.md), [#1376's patch input](1376-proposed-diff.md),
  and [#991](991-compact-rules-evidence.md) revise existing entries without
  changing membership. The `patch` input uses the existing `trellis_rules_diff`
  entry, and compact rules evidence uses the existing check and explain entries.
  The [#1376 budget](1376-rules-for.md#budget) still supersedes [#1455](1455-catalog-budget.md).
- [#1437](1437-usage-skills.md) adds skills and resources, and [#1456](1456-events-extension.md)
  adds Events. The latter's **Unchanged** bullet (“the twelve tools and their
  catalog”) means Events leaves the catalog that `tools/list` returns intact,
  including the accepted additions above. Neither extension adds catalog entries.

The listing follows any further accepted membership amendments.
