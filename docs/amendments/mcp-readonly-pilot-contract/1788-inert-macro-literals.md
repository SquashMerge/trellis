# Amendment (#1788): literal-inert local macros and qualified ecosystem macros

- **Issue:** [#1788](https://github.com/SquashMerge/trellis/issues/1788)
- **Owner ruling:** the owner's 2026-12-17 direction to fill partial gaps; the owner approved building rules A–C of the design note [`docs/design/1788-inert-macro-literals.md`](../../design/1788-inert-macro-literals.md) on 2026-12-20, and on 2026-12-20 accepted the two-part acceptance (section 9) and deferred the cross-document resolver (D)
- **Date:** 2026-12-20
- **Ratification:** Ratified by the supervisor on 2026-12-21, under the owner's amendment-ratification delegation (2026-11-08), after Prime2's source clearance at e4a09617: it adds proofs within the "sound probe" direction ratified for #1738, trusts no name by spelling alone, and changes no stated limit. `std::thread_local!` was ratified by the supervisor on 2026-12-20
- **Amends:** [#1738 opaque Rust regions](1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region)

These rules read only the regions that producer evidence doesn't settle. A `callee` gap that
earns ratified positive producer call-coverage credit leaves the read's inventory first, for
the reads that credit applies to. For Rust, no such credit exists until the R1-based
replacement of #1690's C5 clause 8 (#1789, #1793) is ratified and built: until then these
rules decide every Rust `callee` gap, with or without a producer. No reference seal, producer
row or reference-side result clears a `callee` gap, and no call-side result clears a
reference gap.

- **Literal-inert local macros.** A `macro_rules! m` written in the document's own text,
  outside any macro's tokens, with only lint, `doc`, `rustfmt::skip`, `clippy::…` or plain
  `macro_export` attributes, in a document whose scan is whole and not poisoned, is
  literal-inert when every arm's transcriber:
  - invokes only proved list macros other than `include`, `include_str`, `include_bytes`,
    `concat`, `env` and `option_env`, qualified ecosystem macros, or earlier literal-inert
    local macros of the same or an enclosing block, at most 8 deep, or itself;
  - puts no `!` after a substitution;
  - re-emits a `tt` only verbatim (the matcher's own repetition and separator), between
    group edges, `,` or `;`;
  - uses no `${…}` or `$$`;
  - puts no metavariable, and no `path`, in an attribute;
  - and has no `mod`, `use`, `extern`, `macro` or `macro_rules` token.

  Its matcher puts every capture that can hold an invocation right after a group start,
  `,`, `;`, `=` or `=>`. The document has no `#[macro_use]`. An invocation whose tokens
  carry a `path` attribute is a user macro.

  Every definition of `m` in the document must be literal-inert, and only the first 64
  definitions and 64 KiB of definition text are read. Their analysis is also bounded: 2^18
  steps per document, counting every parsed token, visited element and neighbour set, and 32
  levels of nested groups and repetitions. Past any bound, the definition being read and
  every later one are not literal-inert. An unqualified `m!` inside the
  textual scope of such a definition, and outside every `macro_rules!` body, is
  literal-inert. That scope is the rest of the definition's enclosing block. Its literals
  are skipped as a proved list macro's are. Its other tokens are matched by name, and it
  remains a user macro for calls inside a declaration.

  *Amended by [#1813: a helper attribute's string in its tokens is matched by name](1813-helper-attribute-literals.md).*
- **Qualified ecosystem macros.** `tokio::{select, join, try_join, pin}`,
  `futures::{select, select_biased, join, try_join, pin_mut}`,
  `tracing::{enabled, span, trace_span, debug_span, info_span, warn_span, error_span}`,
  `log::{log, log_enabled}` and `anyhow::format_err` are proved only when qualified by
  exactly their crate. `tokio` and `futures` join the known crates. `thread_local` joins
  the std entries, under their existing rule, with `std` as its only crate.
- **Tokens.** Rust's whitespace (Pattern_White_Space: the ASCII whitespace with vertical tab,
  U+0085, U+200E, U+200F, U+2028 and U+2029) separates tokens wherever these rules read them.
- **Keywords and `macro_use`.** A keyword of every edition (2015's strict and reserved
  keywords; not `async`, `await`, `dyn`, `try` or `gen`) before `!` is the operator, not a
  macro. `macro_use` is read as the attribute only inside an attribute's brackets or a
  macro's tokens, and `use` followed by `<` is a precise-capturing bound
  (`impl Trait + use<'a>`), not a `use` item.
- **Generated bindings.** A document proves no listed, ecosystem, `include!` or local
  macro when any of these holds:
  - a `mod`, `use`, `extern`, `macro` or `macro_rules` token appears in a `macro_rules!`
    body, or in the tokens of an invocation of any macro other than a proved list macro
    (not `include!`) or a qualified ecosystem macro;
  - it invokes some other macro in item or statement position (after `;`, `{`, `}`, an
    attribute's `]`, or at the start), or inside a literal-inert macro's tokens. Other here
    means any macro except a proved list macro (but not `include!`), a qualified ecosystem
    macro, a literal-inert local macro or `macro_rules!`;
  - or it uses `${concat}` or `concat_idents!`.
- **Module loads.** Any `mod` token in a macro invocation's tokens, including a list
  macro's, makes that invocation's region hold any name. A `mod` token in a `macro_rules!`
  body does the same for the definition and for every invocation of that macro name in the
  document.

Any other macro, a macro defined in another document included, stays a user macro.

## Notes

- **Two-part acceptance (owner, 2026-12-20).** Now, without producer call credit: the floor
  falls to the cross-document, rebound-crate and unknown-macro cases, every #1762
  regression and N14–N22 stay `partial`, a fixture covers transitive local-macro
  forwarding, and the no-credit control holds. After R1-based credit: standalone call lists
  for targets that no macro literal names come back `complete` on the documents that credit
  settles, with the removal of the exact credited gaps tested separately from whole-answer
  `complete`.
- **Deferred (owner, 2026-12-20):** the cross-document macro resolver (D in the design
  note) needs its own design.
- **Premise.** Building on textual scope relies on rustc rejecting a macro-expanded
  `macro_rules!` that shadows an existing one (E0659); stable rustc 1.98.1 rejects it, both
  at file level and in a function body. A program rustc rejects has no sites.
- **Where it was ambiguous, the reader keeps documents `partial`:** a definition's whole
  body, matchers included, is scanned for binding words; an invocation inside a
  `macro_rules!` body is never literal-inert; a wild run must border its own group's edge,
  `,` or `;`, not a neighbouring group's delimiter; a transcriber repetition of a `tt` must
  repeat with exactly the matcher's separator; a fixed path in a transcriber is proved only
  when nothing before it, a repetition's last token included, could add a qualifier.

`toolVersion` is unchanged: no input, output shape or catalog text changes, only which
documents an answer counts and names, as for #1738.
