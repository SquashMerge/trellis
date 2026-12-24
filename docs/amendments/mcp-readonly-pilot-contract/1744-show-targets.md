# Amendment (#1744): `trellis_show` on Explore targets

- **Issue:** [#1744](https://github.com/SquashMerge/trellis/issues/1744), slice 6 ([#1869](https://github.com/SquashMerge/trellis/issues/1869))
- **Owner ruling:** `trellis_show` stays a targeted tool, retargeted to Explore's targets, and its fit with Combine is decided later; the owner accepted the approved design's recommendations on 2026-12-17 ([design](../../design/1744-explore-first-surface.md), [PR #1751](https://github.com/SquashMerge/trellis/pull/1751))
- **Date:** 2026-12-17
- **Ratification:** ratified by the supervisor under the owner's delegation, 2026-12-24
- **Amends:** [`trellis_show` (#818)](../../mcp-readonly-pilot-contract.md#trellis_show-818), [the `preview` set](1744-trellis-search.md#the-preview-set)

`trellis_show` has two contracts under one name, and a connection's tool set selects one. The
`preview` set lists, validates and runs the **retargeted** form below. `default` and `all` keep
[#818's classic form](../../mcp-readonly-pilot-contract.md#trellis_show-818) unchanged, and
`explore` has no `trellis_show`. When a later slice adds `full` and moves `default` to
`preview`'s tools, `full` takes the classic form and `default` this one. `toolVersion` is
**86**.

## Input

`{schemaVersion:1, target:string, kind?:"symbol"|"file", view?:"sequence"|"class"|"source",
line?:UInt, workspace?, expectedBasis?}`, closed.

- `target` is a nonempty literal, spelled as `trellis_explore` takes it.
- A symbol takes `view` `sequence` (the default) or `class`, and no `line`.
- A file takes `view` `source` with `line`, from 1. A `line` alone asks for `source`.
- A combination that contradicts itself is `invalid_request` before any read: `line` with
  `kind:"symbol"`, `sequence` or `class`; or `kind:"file"` or `source` without `line`.
- `view` and `kind` are separate enums. A later showable kind or view is one more value.

## Resolution

The target resolves as Explore resolves it, but only to an **indexed** symbol or file. Other
kinds don't resolve, and neither does the path of a file that isn't indexed, which Explore
takes with `kind:"file"` for its rules alone: it is never shown.

## Checks, outcomes and side effect

The checks are #818's, in its order, in the call's admitted snapshot:

1. **Stale pin:** an `expectedBasis` other than the admitted head is `stale`.
2. **Existence:** a target that resolves to nothing is `not_found`. One that resolves to
   several things is `invalid`.
3. **The view's bounds:** a symbol asked for with `line`, or a file without one, is
   `invalid`. Then the browser's own reads decide, exactly as for the classic form.

A target that passes is recorded as #818 and #824 say: only at the call's final successful
send decision, as `recorded` with its `generation`, or `no_viewer` with nothing recorded. No
other outcome, and no failure, records anything.

**Success** is #818's envelope with one optional field, `data.candidates`:
`[{kind:"symbol"|"file", target, label?}]`, at most five. It is present exactly for a
target that resolved to nothing or to several things, and may be empty.

- **Resolved to nothing:** #1639's ranked suggestions among symbols and files, with
  [#1702's labels](1702-labelled-lookup-candidates.md#candidate-labels). They are guidance,
  and never resolve the miss.
- **Resolved to several things:** the matches, in Explore's order. A symbol's `target` is its
  syntax ID, and its `label` the stable lookup key when it has one. The message says when
  there are more than five.

**Failures** are the classic form's. A crate-relative Rust module path (`a::b::f`) also reads
the architecture core, as it does in Explore, so it alone can also fail with `building`,
`invalid_rules` or `bounded_work`. No message names a tool that `preview` lacks.

## The `preview` set

`preview` lists and accepts exactly `trellis_explore`, `trellis_search` and `trellis_show`, in
that order. Its event, prompt and `nextCall` text is unchanged, and names neither search nor
show.

**Budgets.** The retargeted entry is at most 864 code-mode discovery bytes, and `preview` at
most 3,584 (previously 2,702). The bound on its `tools/list` frame, 16,384 bytes, is unchanged.

## Not decided here

How `trellis_show` fits with Combine stays open. Three properties keep it so: `view` is an
extensible enum apart from the target's kind, the target is Explore's own form, and the
outcomes are #818's, with only `candidates` added.

## Interpretations

The approved design leaves these open.

1. **`line` chooses the view when `view` is absent,** so `data.view` is known before
   resolution, on `stale` and `not_found` too.
2. **A contradiction visible in the arguments is `invalid_request`,** as #818 treats a field of
   the other view. One that only resolution shows is the outcome `invalid`.
3. **Candidates have one shape,** #1702's, for a miss and for an ambiguous target. Explore's
   ambiguous answer has a larger candidate with `identity`, which show doesn't need.
4. **A target Explore resolves only as another kind,** such as a directory or a layer, is
   `not_found` with candidates, like any target that resolves to nothing.
