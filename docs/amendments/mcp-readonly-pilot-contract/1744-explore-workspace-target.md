# Amendment (#1744): explicit Explore workspace target

- **Issue:** [#1744](https://github.com/SquashMerge/trellis/issues/1744), [#1775](https://github.com/SquashMerge/trellis/issues/1775)
- **Owner ruling:** The owner-approved [Explore-first design §2.1](../../design/1744-explore-first-surface.md#21-the-workspace-kind) adds workspace declaration, checkout rules and endpoints. The approved #1775 brief records the fixed-prefix cursor and published-core work-bound decisions of 2026-12-18.
- **Date:** 2026-12-18
- **Ratification:** Ratified by the supervisor on 2026-12-22 under the owner's amendment-ratification delegation (2026-11-08).
- **Amends:** [#1584 input and resolution](1584-explore.md#session-selection-and-input), [#1584 applicability](1584-explore.md#applicability-and-defaults), [#1584 rows](1584-explore.md#closed-output-and-rows), [#1584 metadata](1584-explore.md#exact-metadata-and-closure), [#1584 source scope](1584-explore.md#source-scope), [#1584 admission and fit](1584-explore.md#admission-hints-and-fit), [#1639 lookup failures](1639-explore-lookup-failures.md#lookup-failures), [#1705 kind order](1705-explore-rule-targets.md#rule-targets), [#1705 lookup](1705-explore-rule-targets.md#lookup-failures), [W1 describe](../../mcp-readonly-pilot-contract.md#trellis_workspace_describe-w1), [#780 coverage documents](../../mcp-readonly-pilot-contract.md#amendment-780-describe-pages-the-failed-and-partial-semantic-documents)

`toolVersion` is **80** (previously 79, #1840), once for the
#1775 batch. `schemaVersion` remains 1. No classic tool is removed, no profile
membership or default changes, and no later design slice is activated.

## Resolution and admission

Append `workspace` to the existing kind order. Only explicit
`{target:".",kind:"workspace"}` resolves it; implicit `.` remains a directory.
The resolved candidate has `path:"."`, `lookupKey:"."` and
`identity:{workspace:{label}}`. Every other explicit workspace literal fails
`not_found`, with `attemptedKind:"workspace"`, the updated `acceptedKinds`, and
`candidates:[{kind:"workspace",target:"."}]`, even if it names another kind.

A workspace attempt uses one evidence admission, one configuration capture and
one finish fence. Before the first valid snapshot it fails retryable
`index_not_ready`, with describe's `indexState` (`indexing` or `reconciling`)
and nullable describe-shaped `progress:{completed,total}` on the error.
`currentBasis` and `currentContentHash` remain null, with ordinary resolved
checkout attribution. This exception belongs only to explicit workspace
startup; other failures are unchanged. Architecture `building` retains its
separate phase/count progress and retry fields.

*Amended by [#2083: every MCP read starts the index](2083-every-read-starts-the-index.md): this now holds for every target and all three tools; if the index keeps failing, the answer is `store_unavailable`.*

An admitted prior head remains a success during reconciliation: declaration
reports `indexState:"ready"`, `progress:null`, all five head language rows,
and the envelope's sampled `catchingUp:true`.

## Declaration

The workspace default is `declaration`. `callers`, `callees`, `references` and
`source` are not applicable. Existing kind defaults are unchanged. Metrics and
structure are introduced by their own later amendments.

The section repeats a mandatory fixed prefix on every page:

1. One `workspace_status` row `{indexState,progress,watcherDegraded,toolVersion,searchIndex}`.
2. Five `language` rows, exactly describe's `LanguageStatus` in #22 order.

Then it pages `app` rows (#1584 `AppRef`) in inventory order and a trailing
`no_app:{fileCount}` row when present. An app's manifest, else authored name,
is its Explore app selector. Compact languages retain `language`, `coverage`
and `semantic.{available,freshness,documentStatus}`. Compact apps retain
`name,kind,manifest,roots,entries,languages,fileCount` inside their AppRef.

*Amended by [#1852: a compact answer leaves out what has nothing to report](1852-short-compact-answers.md#a-missing-field).*

*Amended by [#1941: the workspace overview](1941-workspace-overview.md): order of the apps, truncation, the compact languages and configuration, and a next call.*

`meta.workspace={workspaceLabel,limits,apps:{state}}`. App state is sampled
passively from the selected pin and that attempt's captured rules, never by
requesting or waiting for a core. Only `ready` emits app/no-app rows;
`building`, `invalidRules` and `unavailable` emit neither. Language coverage
comes from the admitted head; search combines that head's coverage with live
availability, and watcher health is runtime-sampled. Partial follows describe's
existing native and semantic coverage/pending policy. There is no completeness
claim. `paths` does not scope declaration.

*Amended by [#2182: Explore asks for the architecture build it needs](2182-explore-asks-for-the-build.md).*

Only app/no-app rows consume `limit` (default 20, 1–50), cursor and total.
Offset equal to total repeats the fixed prefix with no pageable rows or
continuation; past total is `range_too_large`. Fixed rows and metadata are
charged on every byte-fit probe, including isolated continuation probes.
The section keeps the 24,576-byte page target and inherited complete-frame
bounds. An unfit required continuation fails instead of returning a cursor
that cannot advance.

## Rules and endpoints

Workspace rules share the classic prepared check: `core.references_in` then
`rules::evaluate_prepared` with captured config, prepared rules/interfaces,
caller path globs and the same deadline callback. Explore uses only its
matching published core. It never builds one or creates a scoped fallback.

Rows are exactly `rule_instance`, `rule_test_only`, `rule_unassigned` and
`rule_external_package`, in #714 order, with stable order within each status.
Only instance families consume `limit` (default 20, 1–50). There is no
governance, dependency or observed-user work. `meta.rules` retains the rules
descriptor, whole-check header counts (#932) and page-local semantic bases.
Evidence sampling, limits and least-fresh row labels are unchanged; the
section is structurally partial. Applicable hints use pinned Explore rule
targets. Missing/invalid rules, building, bounded work, deadlines and revision
conflicts are typed failures; an attempted failure fails the whole call.

*Amended by [#1940: a missing rules file is an answer](1940-missing-rules-file.md): `rules` is left out, and the other sections answer.*

**Known parity gap, outside N1-N7:** classic `rules_check(paths)`
can succeed by scoped fallback after whole-core `bounded_work`. Explore
returns typed `bounded_work` in that case. Where both succeed, rows, order,
headers and path selection are equal. The named
`explore_workspace_1775_bounded_core` test records this gap. Nothing is lost
while the classic tool remains. Removing it (design slices 8-9) needs the
owner's own approval of this gap.

Endpoints reuse the complete unfiltered #851 extraction order and header.
They retain matched, serverOnly, clientOnly and duplicate routes. With
`paths`, select by the handler or any actual client witness **before**
choosing five sampled sites. Keep opposite-side witnesses and original
counts. Empty/not-extracted inventories remain successful; attempted
architecture failures remain typed. Endpoint instance input is not added.

## Status coverage and discovery

The sibling status slice adds `trellis status --coverage-documents
[--language L]`: an opt-in complete bounded #780 document list, same
selection/reasons/order, or a typed size error without partial output.
`--language` requires the flag. Without it status and daemon args are
unchanged. This does not remove or change classic MCP coverage paging.

Explore's description carries the shared snapshot, catch-up, pin/restart,
partial, retryable and untrusted-text rules. Its rendered entry is at most
1,664 bytes, its rendered set at most 1,728 and its description at most 448.
The pre-amendment-7 advertised JSON bounds remain 3,072 bytes and one tenth
of the default catalog; full Explore remains at most 12,288 bytes. Preserve
the classic 19,101-byte discovery pin, 65,536-byte default list frame and
#1725 full-schema headroom. This amendment does not adopt amendment 7's
relaxed raw bounds or future profile contracts.
