# Amendment (#1685): measure Rust event format arguments and `matches!` scrutinees

- **Issue:** [#1685](https://github.com/SquashMerge/trellis/issues/1685)
- **Owner ruling:** [#1685](https://github.com/SquashMerge/trellis/issues/1685) proposes extending native measurement to plain-format event macros and `matches!` scrutinees.
- **Date:** 2026-12-13
- **Ratification:** Ratified by the supervisor on 2026-12-13 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner-approved #1685 (2026-12-13), extending Decision 0019's allowlist to plain-format tracing/log event macros and matches! scrutinees, with field forms and patterns kept opaque, as confirmed in the supervisor's source review.
- **Amends:** [Decision 0019, items 1–6](../../semantic-evidence/decisions/0019-rust-expression-macro-measurement.md#decision)

- **Event macros.** Add `trace!`, `debug!`, `info!`, `warn!` and `error!` as bare names or
  under `tracing::` or `log::`, with the existing parsed-path rule. Re-parse their
  token trees as ordinary Rust argument lists and apply item 4 with the format string
  at argument zero. The first argument must be a string literal (ordinary or raw) or
  a macro invocation supplying the format string. Structured forms with `target:`,
  `parent:` or `name:` metadata, fields such as `key = value`, or leading `%`/`?`
  sigils remain whole-invocation gaps. A named formatting argument after the format
  string follows the existing format rule.
- **`matches!`.** Add the bare name and `std::`, `core::` or `alloc::` paths. Measure
  the first expression only when the argument-list re-parse isolates it with a real
  separating comma. A parse error after that separator need not hide the scrutinee.
  The pattern and any guard remain a gap, even if their tokens also parse as
  expressions. When the scrutinee cannot be isolated, record the whole invocation
  as a gap.
  *Amended by [#1684: producer references in the residual gaps of both macro forms](1684-producer-references-in-native-gaps.md).*
- The existing expansion bounds apply. `src/native_rust_macros.rs` is already an
  input to both build digests, so the extractor and semantic join-input digests
  rotate with this change.
