# Amendment (#1958): a path in a macro's arguments is a gap

- **Issue:** [#1958](https://github.com/SquashMerge/trellis/issues/1958)
- **Owner ruling:** none yet. The text is proposed for the owner's approval
- **Date:** 2026-12-26
- **Ratification:** pending the owner's approval
- **Amends:** [#1688 searched documents and gaps](1688-reference-completeness.md#searched-documents-and-gaps), [What a reference means](../../rules.md#what-a-reference-means)

Rust macros such as `format!`, `vec!` and `assert_eq!` are measured for calls
([Decision 0019](../../semantic-evidence/decisions/0019-rust-expression-macro-measurement.md)),
so they aren't recorded as gaps. References aren't read from their arguments, though, and an
answer could be `complete` while a use in a macro was missing.

The row for `opaqueMacros` becomes:

| Cause | The document's source is uncovered because |
| --- | --- |
| `opaqueMacros` | macro or attribute text wasn't read for references: a recorded gap, or a path (`a::b`) in the arguments of a macro that Decision 0019 measures |

Calls and types that a semantic producer proves in such a macro are still listed; the file
remains a gap. A macro without a path, such as `vec![1, 2]`, adds no gap. A single name
doesn't either: it is declared in the same file, or the `use` that brings it in is read.

The gap is at the first such path, or at the first recorded gap if the file has one. To find
the path, the probe also reads the measured macros of each searched Rust file that has no
recorded gap.

Paths in macro arguments still give no reference, except where a semantic binding proves a
call or a type there. A rule check doesn't report them as unknown.
