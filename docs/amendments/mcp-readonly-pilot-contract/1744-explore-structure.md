# Amendment (#1744): the Explore structure aspect

- **Issue:** [#1744](https://github.com/SquashMerge/trellis/issues/1744), [#1783](https://github.com/SquashMerge/trellis/issues/1783)
- **Owner ruling:** The owner-approved [Explore-first design §2.3](../../design/1744-explore-first-surface.md#23-the-structure-aspect), [applicability](../../design/1744-explore-first-surface.md#25-applicability-after-this-design) and [labels](../../design/1744-explore-first-surface.md#26-completeness-and-labels-per-new-answer) add a grouped reference view to Explore, with the approved narrowings N1, N6 and N7.
- **Date:** 2026-12-18
- **Ratification:** ratified 2026-12-24 by the supervisor, under the owner's delegation
- **Amends:** [#1584 input](1584-explore.md#session-selection-and-input), [#1584 applicability](1584-explore.md#applicability-and-defaults), [#1584 rows](1584-explore.md#closed-output-and-rows), [#1584 metadata](1584-explore.md#exact-metadata-and-closure), [#1584 source scope](1584-explore.md#source-scope), [#1584 admission and fit](1584-explore.md#admission-hints-and-fit), [#775 groups](../../mcp-readonly-pilot-contract.md#amendment-775-references-group-by-directory-or-package), [#837 app groups and prefix](../../mcp-readonly-pilot-contract.md#amendment-837-references-group-by-app-and-a-directory-prefix), [#908 descriptors](../../mcp-readonly-pilot-contract.md#amendment-908-grouped-references-page-only-their-rows), [#1688 summary](1688-reference-completeness.md#the-summary)

`toolVersion` is **82** (previously 81, #1853). `schemaVersion` remains 1. The classic
`trellis_references` tool, every profile's membership and the existing kind defaults are
unchanged.

## Input and views

Append `structure` to the aspect order. It applies to `workspace`, `directory`, `layer` and
`app` targets, and is `not_applicable` for every other kind. No kind has it by default.

The relation is the outbound reference relation of the sources in M∩S. Destinations are
never filtered. A section has one or two views of that one relation:

| Target | Views, in order | Within the work bound, equals `trellis_references` with |
|---|---|---|
| directory D | `directory` | `groupBy:"directory"`, `prefix:D` (no prefix for `.`) |
| workspace | `app` | `groupBy:"package"` |
| app, layer | `app`, `directory` | both groupings over the member sources |

- The `app` view is #837's `package` grouping. `noApp` is always its own group, also when
  the checkout has no app.
- The `directory` view is #775's grouping, with #837's relative depth on a directory target.
- Both views of one section sum the same sites, so the sums of their rows' `sites` are
  equal. They are never added together.

Optional `depth` (1–32) applies to the `directory` view only. It counts segments below a
directory target, and from the root for an app or layer target. Omitted, a group is the
whole directory name. A `depth` without explicit `aspects` that contain `structure`, or out
of range, is `invalid_request`. The server checks this; the input schema states the range.

**Prefixes (N6, N7).** There is no `prefix` input. #837's package grouping under a prefix P
is the workspace target with `paths:["P/**"]`. An app under P at relative depth d is the app
target with `paths:["P/**"]` and `depth` equal to P's segment count plus d.

## Rows and metadata

Rows are tagged `reference_group`:
`{view:"app"|"directory",source:GroupEnd,target:GroupEnd|ExternalIdentity|null,sites:UInt,production:UInt,test:UInt}`.

`GroupEnd={group:Text,target:{kind,target}|null}`. `group` is the #775/#837 text. `target` is
the Explore target that opens the group: the directory, a detected app's manifest path, or
an authored app's name. It is null for `noApp`.

Unresolved sites are rows with `target:null`. Self and external groups are rows like any
other. Each view keeps #775's order: `sites` descending, then source, then target.

A compact row leaves out a `GroupEnd`'s `target` when it is exactly
`{kind:<view>,target:<group>}`, so a `GroupEnd` without `target` has that one. `view` joins
the section's `meta.defaults` (#1672). Full rows carry every field.

The section adds:

- `meta.structure.views:[{view,depth:UInt|null,total:UInt}]`, the same on every page. `total`
  is the view's number of rows, which can differ between views. The section's `page.total` is
  their sum;
- `meta.structure.externalPackages`, #908's descriptors of this page's external targets. Each
  is charged to the first row on the page that needs it;
- `meta.references.out`, the relation's `ReferenceHeader` without `groupBy`, which `views`
  replaces. It carries #1688's one `completeness`, the same on every page and for every view.
  Its `truncated` is always false. The section is `partial` when its `status` is.
  `partialFiles` names only the selected sources; `trellis_references` with `paths` keeps the
  checkout-wide list.
  *Amended by [#1863: an index without files is `partial`](1863-explore-empty-paths.md#an-index-without-files).*

## Paging and failures

One cursor covers the views in order, and a page may hold rows of both. `limit` is rows per
page (default 20, 1–50), within the 24,576-byte page target. Offsets, `expectedBasis`,
`over_budget` and the frame bounds are Explore's own.

The section reads the published architecture core and never builds one. `invalid_rules` fails
only the `app` view, so a directory target asked for with its `kind` and `aspects:["structure"]`
answers under a missing or invalid rules file. Without a `kind`, or without `aspects`, an
invalid one fails the whole call, which reads the rules for more than the view.
`building`, `bounded_work` and `deadline_exceeded` are typed failures of the whole call.

Interpretation of design §2.3, which names `building` for the app view: the failure follows
from reading the architecture core, so it is the same for apps, layers, directories and the
workspace. Nothing is omitted instead, since an omission never hides an attempted read (#1584).

When a call with a `kind` asked for `structure` with other aspects, the `building` message
names the requested aspects that apply to the target and wait for the core, then those that
apply and can be asked for now. An app, layer, endpoint or rule target is itself resolved from
the core, so all its aspects wait, as do those of a symbol named by a Rust module path. Without
a `kind`, finding the target waits, and the message names no aspect.

*Amended by [#1939: a declaration without `kind`](1939-explore-without-kind.md) finds a declaration without waiting.*

**Known parity gap.** `trellis_references` with a `prefix` or `paths` can still answer by a
scoped fallback when the whole core is over its work bound. `structure` answers `bounded_work`.
