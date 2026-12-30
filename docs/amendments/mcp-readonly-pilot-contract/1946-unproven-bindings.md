# Amendment (#1946): unproven callers are split by what their bindings say

- **Issue:** [#1946](https://github.com/SquashMerge/trellis/issues/1946)
- **Owner ruling:** the text below is approved, to be built for 0.3 (owner, 2026-12-25)
- **Date:** 2026-12-25
- **Ratification:** ratified by the owner, 2026-12-25
- **Amends:** [#1674 the summary](1674-answer-completeness.md#the-summary), [#1852 metadata](1852-short-compact-answers.md#metadata)

An incoming-calls `completeness` whose `unprovenSites` isn't 0 has `unprovenBindings`, in compact and full answers. It splits `unprovenSites` over the same sites, and its counts sum to it: `noTarget`, no binding or no single target; `pointsHere`, a fresh binding to the selected declaration with a `dispatch` boundary; `pointsElsewhere`, a fresh binding to another declaration with a `dispatch` boundary; `stale`, any other binding. A count of zero is left out. `pointsHere` says which declaration the type checker sees, not which body runs, and `pointsElsewhere` doesn't prove that the selected declaration can't run. A row whose binding isn't current keeps its `bindingMatch` and is counted in `stale`. `boundSites`, `unprovenSites` and `status` are unchanged.

*Amended by [#1982: an external name that may be the checkout's own](1982-external-may-be-ours.md).*

*Amended by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*

*Amended by [#2046: what `callers` says after an edit](2046-answers-after-an-edit.md).*

`toolVersion` stays **90**, which no release has yet.
