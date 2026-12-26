# Amendment (#1958): a path or import in a measured macro is a gap

- **Issue:** [#1958](https://github.com/SquashMerge/trellis/issues/1958)
- **Owner ruling:** none yet. The text is proposed for the owner's approval
- **Date:** 2026-12-26
- **Ratification:** pending the owner's approval
- **Amends:** [#1688 searched documents and gaps](1688-reference-completeness.md#searched-documents-and-gaps), [What a reference means](../../rules.md#what-a-reference-means)

Trellis reads the calls in some Rust macros, such as `format!`, `vec!` and `assert_eq!`
([Decision 0019](../../semantic-evidence/decisions/0019-rust-expression-macro-measurement.md)),
so these macros aren't recorded as unread. It doesn't read file references from them, though,
and an answer could be `complete` while a use in such a macro was missing.

The row for `opaqueMacros` becomes:

| Cause | The document's source is uncovered because |
| --- | --- |
| `opaqueMacros` | Rust macro or attribute text wasn't read for file references: a recorded gap, or a path, an import or an unreadable token in a macro that Decision 0019 measures |

- **What counts.** Every path with `::`, `use` and `extern crate` in the text of the macro. The macro's own path counts too, and so does a path of the standard library: `tracing::info!("x")` and `std::println!("x")` make the file a gap.
- **What doesn't.** Strings, comments, a type argument such as `parse::<u8>()`, and a single name such as `f` in `vec![f]`: it is declared in the same file, or the `use` that brings it in is read outside the macro.
- **Where the gap is.** At the first recorded gap if the file has one, otherwise at the first path, import or unreadable token.
- **Semantic evidence.** A call or type in the checkout that a semantic producer proves in such a macro is still listed. The file remains a gap, because nothing is known about the other paths.
- **Rule checks.** A rule check doesn't report such a path, neither as a deviation nor as unknown, unless a semantic producer proves it.

For this, the probe also reads the measured macros of each searched Rust file that isn't
already a gap, from the same snapshot, and checks the deadline for each macro. `toolVersion`
doesn't change, and there is no reindex.
