# Amendment (#1744): the 15 older tools are removed

- **Issue:** [#1744](https://github.com/SquashMerge/trellis/issues/1744), slice 9
- **Owner ruling:** on 2026-12-24 the owner directed that the 15 old tools go away in 0.3, with no `full` set in between, and that the benchmark runs before the release ([ruling](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8052241351)); the rest follows the design the owner accepted on 2026-12-17 ([design](../../design/1744-explore-first-surface.md))
- **Date:** 2026-12-24
- **Ratification:** ratified by the supervisor under the owner's delegation, 2026-12-25; it carries out the owner's rulings linked above
- **Amends:** [Tool catalog](../../mcp-readonly-pilot-contract.md#tool-catalog), [`Limits`](../../mcp-readonly-pilot-contract.md#shared-schema-and-limits), [the one tool set](1744-tool-profiles.md#the-set), [Explore](1584-explore.md#exact-metadata-and-closure) and its [compact metadata](1852-short-compact-answers.md#metadata), [#1698 bookkeeping keys](1698-data-keys-and-full-detail-bound.md#amendment-1698-1699-datas-top-level-keys-in-the-advertised-envelope-and-a-full-detail-explore-frame-under-the-host-cap)

These tools are removed, with their input and output schemas, their framing and their paging:
`trellis_workspace_describe`, `trellis_find_symbols`, `trellis_search_symbols`,
`trellis_declaration`, `trellis_outgoing_calls`, `trellis_incoming_calls`,
`trellis_call_graph`, `trellis_read_source`, `trellis_references`, `trellis_rules_check`,
`trellis_rules_explain`, `trellis_rules_diff`, `trellis_rules_for`, `trellis_endpoints`,
`trellis_metrics`, and #818's form of `trellis_show`. `toolVersion` stays **90**. Two fields
of answers go too, [below](#fields-that-go-with-them), but the changes of one merge batch share one
[version bump](../README.md#version-bumps-once-per-merge-batch).

The hidden `trellis mcp --classic-tools` and the attach payload's `classicTools`, which only a build
with `test-support` had, are gone as well.

**What stays in force.** Explore, `trellis_search`, `trellis_show` and the CLI are defined partly
by reference to those tools' sections. Where they are, the cited rows, evidence, order, verdicts,
counts and failures keep their definition there. Everything else in those sections is history.
The CLI's contracts are unchanged.

**What is lost** is N1 to N7 of the
[design](../../design/1744-explore-first-surface.md#8-narrowings-approved-by-the-owner-2026-12-17),
and, by the owner's rulings of 2026-12-24 ([first](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8052587092), [second](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8055049959), with a [correction](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8054874567)):

| Input or answer of a removed tool | Now |
|---|---|
| Picking a semantic producer (`semanticProducerId`) | Dropped. Explore uses each language's default. `trellis query --semantic-producer-id` is unchanged. |
| Filtering rule rows by `status` | Dropped. A rules section lists all production rows, then all test-only rows, each with deviations first, then unknown, then conforming. So test-only deviations come after every production row; the check's `counts` and `testCounts` say how many there are. A layer or app target lists its governance, dependencies and observed users before the rule rows. |
| Callers over several hops (`trellis_call_graph` with `direction:"callers"`) | Dropped. Explore gives one hop. |
| Callees over several hops (`trellis_call_graph` with `direction:"callees"`) | The CLI: `trellis query --seed <id> --depth N`. Explore gives one hop. |
| Names of external callees (`includeExternal`) | Explore's `callees`, in compact and in full answers ([#1903](1903-explore-homes.md)) |
| A rule's references summed by declaration (#990) | `groupBy` in Explore's `instance` ([#1903](1903-explore-homes.md)) |
| An answer about a few files when the whole checkout is over the work limit | The CLI: `trellis rules check --path` and `trellis references --path` |
| References summed by directory or package for a few files when the whole checkout is over the work limit | Dropped. `trellis references --path` lists those files' references without sums. Below the limit, Explore's `structure` gives the sums. |

## Fields that go with them

`Limits` in Explore's workspace metadata loses `callDefaultLimit`, which
was the default of the old call lists. Explore's `OutgoingMeta` loses the optional
`externalOmitted`, in full and in compact answers: Explore lists external callees, so it never sent
that count.

**The list of bookkeeping keys goes too.** #1698 kept 17 keys of `data` out of the advertised
schemas. No remaining tool's `data` has one, so every top-level key is advertised, as it already was
for these three.
