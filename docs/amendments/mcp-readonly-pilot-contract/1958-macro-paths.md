# Amendment (#1958): a path or import in a measured macro is a gap

- **Issue:** [#1958](https://github.com/SquashMerge/trellis/issues/1958)
- **Owner ruling:** the change goes into 0.3, and the text below is approved (owner, 2026-12-26)
- **Date:** 2026-12-26
- **Ratification:** ratified by the owner, 2026-12-26
- **Amends:** [#1688 searched documents and gaps](1688-reference-completeness.md#searched-documents-and-gaps), [What a reference means](../../rules.md#what-a-reference-means)

Trellis measures calls in selected Rust macro arguments ([Decision 0019](../../semantic-evidence/decisions/0019-rust-expression-macro-measurement.md)). This does not measure structural file references, so a reference could be missing from a `complete` answer.

The row for `opaqueMacros` becomes:

| Cause | The document's source is uncovered because |
| --- | --- |
| `opaqueMacros` | Rust macro or attribute text wasn't read for file references: a recorded gap, or a path, an import or an unreadable token in a macro that Decision 0019 measures |

- **What counts.** Every path with `::`, every `use` import and every `extern crate` in the text of the macro. The macro's own path counts too, also one of the standard library: `tracing::info!("x")` and `std::println!("x")` make the file a gap.
- **What doesn't.** These don't count under this rule: strings, comments, an `impl Trait` capture list such as `use<'a>`, and single names such as `f` in `vec![f]`. `parse::<u8>()` doesn't count either, but `parse::<crate::T>()` does.
- **Limit.** A bare call such as `info!("x")` doesn't add a gap by itself, even if the macro's name comes from `#[macro_use]` or an outer `macro_rules!`. Such names remain uncertain under `rustNames`, which the completeness summary lists when the answer searches Rust source.
- **Where the gap is.** At the first recorded gap if the file has one, otherwise at the first path, import or unreadable token.
- **Semantic evidence.** A call or type in the checkout that a semantic producer proves in such a macro is still listed. The file remains a gap even if every path is proved, because the check doesn't compare the two.
- **Rule checks.** A rule check reports such a path or import neither as a deviation nor as unknown. Only a call or type in the checkout that a semantic producer proves is checked.

The probe reads documents and recorded gaps in one grouped read, as before. After that it
reads the measured macros of each searched Rust file that isn't already a gap, from the same
snapshot, and checks the deadline for each macro. `toolVersion` doesn't change, and there is
no reindex.
