# Amendment (#1744): Explore parity for rules, routes, new files and callers

- **Issue:** [#1744](https://github.com/SquashMerge/trellis/issues/1744), [#1783](https://github.com/SquashMerge/trellis/issues/1783)
- **Owner ruling:** The owner-approved [Explore-first design §2.4](../../design/1744-explore-first-surface.md#24-parity-rules-prospective-files-and-callers), with owner answers 5 (prospective files) and 6 (callers bound elsewhere).
- **Date:** 2026-12-18
- **Ratification:** ratified 2026-12-24 by the supervisor, under the owner's delegation
- **Amends:** [#1584 input and resolution](1584-explore.md#session-selection-and-input), [#1584 rows](1584-explore.md#closed-output-and-rows), [#1584 metadata](1584-explore.md#exact-metadata-and-closure), [#1584 source scope](1584-explore.md#source-scope), [#1639 lookup failures](1639-explore-lookup-failures.md#lookup-failures), [#1705 instance](1705-explore-rule-targets.md#rule-targets), [#1376 path validator](1376-rules-for.md#the-tool), [#1700 completeness of a page](1700-call-list-paging.md#completeness-of-a-page), [#1674 summary](1674-answer-completeness.md#the-summary), [#1684 display](1684-producer-references-in-native-gaps.md#explore-and-architecture-display), [#1638 shared paths](1638-incoming-omits-points-elsewhere.md#amendment-1638-incoming-calls-leave-out-pointselsewhere-callers-by-default)

`toolVersion` is **82** (previously 81, #1853). `schemaVersion` remains 1. Every classic tool
is unchanged.

## An app target's check rows

The `rule_instance`, `rule_test_only` and `rule_unassigned` rows of an app target are exactly
the rows `trellis_rules_check` keeps for that app: the whole check's rows in the app's #784
bucket, which can attribute an instance by its destination. External packages have no
`rule_unassigned` row there. `paths` still selects sources.

`meta.rules.check` keeps the whole check's `counts`, `testCounts`, `apps` and `noApp`. The
app's governance, configured dependencies and observed users are unchanged. A layer target
keeps M∩S, because check has no layer filter.

**Known parity gap.** `rules_check(app,paths)` can still answer by a scoped fallback when the
whole core is over its work bound. The app target answers `bounded_work`, as the
[workspace target](1744-explore-workspace-target.md#rules-and-endpoints) does.

## Endpoint instance

Routes that share one literal are candidates that differ in `identity`, which is
`{ordinal,configuration}`. To select one, send the same `target` with `kind:"endpoint"`,
`instance` equal to that `identity`, and `expectedBasis`. A non-null `configuration` is exactly
`{path,source,contentHash}`, the rules file's descriptor, its hash 64 lowercase hex digits.

- An `instance` of another shape, or without `expectedBasis`, is `invalid_request`.
- A `configuration` whose `contentHash` is not the attempt's captured rules file's, or that
  is null when there is one, fails `revision_conflict`.
- An ordinal that is not one of the literal's routes fails `not_found`.

On a page of candidates with endpoints, the first endpoint candidate carries a `note` that
says this. A rule `instance` (#1705) is unchanged.

## Prospective files

With `kind:"file"`, a literal that is not an indexed path is a **prospective file** when it
passes the `trellis_rules_for` path validator (#1376). Any other such literal is
`invalid_request`, with a message that names `target`.

- It resolves with `identity:{path,indexed:false}`.
- Only `rules` applies, and is its default. Every other aspect is `not_applicable`.
- The section has one `governance` row, evaluated as `trellis_rules_for` evaluates it: from
  the live rules file, the path and the head's manifests. It reads no source and no
  architecture core, so it never answers `building`. `partial` is false.
- A path outside `paths` gives an empty section with total 0.
- It fails `rules_not_found`, `invalid_rules`, `bounded_work` or `invalid_request`. Without a
  valid rules file it fails also when `paths` leaves the file out, as an indexed file does.
  *Amended by [#1940: a missing rules file is an answer](1940-missing-rules-file.md): `rules` is left out as `rules_not_found`.*
- With `kind:"file"`, this replaces the lookup failures of #1639 and #1705: a rule name, a tool
  name, the rules file's path or a mistyped path is a prospective file too. Every other kind,
  and no kind, keeps them.

Without `kind`, such a literal stays `not_found`. Its candidates end with
`{kind:"file",target:<path>}`, after at most four ranked suggestions.

## Callers and callees

**A pinned last page.** #1700's completeness of a page applies to the `callers` and `callees`
sections. A last page (`nextOffset` null) past offset 0, read at an `expectedBasis`, counts
the whole relation the section lists. An unpinned page past offset 0 is `partial`. On the last
page its note says to pass `expectedBasis`; when more pages follow, it gives the next offset.
A page that has a `nextOffset` is never `complete`.

*Amended by [#1966: the calls can be `complete` while uses follow](1966-uses-in-callers.md#what-stays-the-same).*

`boundSites` and `unprovenSites` count the whole relation on a page at offset 0, as before, and
on such a last page. Any other page counts only the native calls it lists, as #1700 does.
*Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#every-page-counts-the-whole-list).*

**A page before producer rows.** When only producer rows follow, `completeness.truncated` and
the section's `labels.truncated` are true, as in the call tools (#1690). This replaces #1684's
rule that a reference-only continuation does not signal call truncation.
*Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#every-page-counts-the-whole-list).*

**Callers that point elsewhere.** This replaces, for Explore, #1638's rule that the `callers`
section leaves out what `trellis_incoming_calls` does. A `pointsElsewhere` caller is left out
only when its binding proves its other target by #1674's test: a fresh direct or external
binding. Every other `pointsElsewhere` caller is listed with its `bindingMatch`, and is
counted once, in `unprovenSites`. `pointsElsewhereOmitted` counts only the proven ones.
`boundElsewhereOmitted` (#724) is unchanged.
*Amended by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*
