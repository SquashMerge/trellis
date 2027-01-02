# Amendment (#1802): include-capable gaps and a direct leading `..`

- **Issue:** [#1802](https://github.com/SquashMerge/trellis/issues/1802)
- **Owner ruling:** on 2026-12-20 the owner ruled, on the #1795 design (question 7), that these #1738 corrections land first, on their own, under supervisor ratification; see the design note `docs/design/1795-textual-completeness.md` on PR #1801, cleared by Prime at `1fcb9d88`
- **Date:** 2026-12-20
- **Ratification:** Ratified by the supervisor on 2026-12-21 under the owner's amendment-ratification delegation (2026-11-08), after Prime's source clearance at ac4b130c: it closes holes in the "sound probe" direction ratified for #1738, found with compiled stable-Rust controls, and relaxes only the `..` rule, for a proved anchor
- **Amends:** [#1738 opaque Rust regions](1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region)

#1738's name and reference probes could report `complete` while a macro, or a renamed
`include`, loads source Trellis never captured or searched. In Prime's compiled controls the
gap holds no literal and no target name. This amendment makes each such construct a gap for
every name and reference probe (incoming calls, caller graphs and #1684's reference coverage),
and so for `complete`. It reads only the regions and texts #1738 already reads, plus one
metadata listing of the revision's Rust documents for renames, with a per-document search.

## Include-capable gaps

An opaque Rust region could hold any name, wherever it holds any of these:

- **A built-in `include!` inside another macro's tokens or a `macro_rules!` body.** Its path
  resolves from wherever the macro is invoked, not from the document that writes it. A macro
  in `src/defs/relay.rs` holding `include!("../piece.inc")` and invoked from `src/main.rs`
  reads `piece.inc` at the checkout root. Such an `include!` is never looked up, and it is a
  gap, as an unfollowed one is.
- **A direct `include!` the lookup doesn't follow.** That is #1738's rule, unchanged. Every
  computed path is a gap, those built on `env!("OUT_DIR")` included: a descending suffix proves
  nothing, since the output directory can hold a symbolic link into the checkout.
- **The word `include` in code inside a user macro's tokens, a literal-inert macro's tokens or
  a `macro_rules!` body.** `macro_rules! invoke { ($m:ident) => { $m!(stringify!(piece)) }; }`
  with `invoke!(include)` loads an uncaptured file. The word as an expression inside a proved
  list macro's tokens is not a signal.
- **A macro named `include` that is not the proved built-in**, such as `facade::include!` or
  `$crate::include!`.
- **A macro invoked through a metavariable** (`$m!`, `$m ! $args`), whatever its tokens.
- **Any `mod` token in a macro's tokens** (#1788 C4, unchanged).

*Amended by [#1795: a `textual` status for incoming calls](1795-textual-completeness.md).*

*Amended by [#2154: a module's file must be indexed](2154-module-files.md).*

Each holds any name from its own first token. A followed include whose text holds one carries
it to the including region, at any depth, as #1738's summaries already do. The scan treats a comment between `$` and its
name as part of the metavariable (`$ /* … */ m!`), and never takes a keyword-named metavariable
(`$if !`) for the `!` operator.

**A Rust document unmeasured whole** (parser recovery, walk bounds, a kept file module, a
failed tuple) was matched by name over its raw text, which sees none of these. Its tokens are
now scanned too, with #1738's rules. Any of the constructs above holds any name there, and so
does an `include!`, a `mod` in a macro, or a literal a user macro keeps. A comment in a
`macro_rules!` matcher or transcriber can make the parser recover, which is how
`$ /* … */ m!` reaches this case.

**Uncertainty holds any name.** #1738 kept the rest of a region as code wherever its scan
stopped, unsure of a token boundary. A name or reference probe cannot see an include-capable
construct in text it cannot read, though. So a region, or a document unmeasured whole, holds
any name from where the scan stopped. Its text also stays code, so a call probe still matches
by its `(`. To keep such stops rare, a lifetime or label may start with any XID_Start character
(`'α`), as rustc reads it; identifiers already take any non-ASCII character.

## Include renames

A rename of the built-in `include` lets another document invoke it with no literal and no
`include` token of its own. `pub use std::include as inc;` in `facade.rs`, with
`facade::inc!(stringify!(piece))` elsewhere, loads an uncaptured `src/piece`.

- **Every selected Rust document of the revision that holds the token run `include` `as`
  name**, outside comments and literals (a `use` leaf, a grouped `use` tree, or the same run
  in a macro's tokens; `r#include` too), is a gap document at the rename. It counts in every
  name and reference answer for a Rust name, whether or not the answer searches it, and even
  when its own coverage is complete. Where the tokenizer stops, unsure of a token boundary, an
  `include` in the unread rest counts at that place.
- **Every selected Rust document admitted without its text** (#576) counts the same way, at
  line 1, since it could hold such a rename.
- **The read.** One grouped metadata read lists the selected Rust documents, including those
  admitted without their text. Then, one document at a time and under the answer's deadline,
  a checked search of that document's bytes (one row by key) asks whether it holds `include`.
  Only documents that do are read and token-scanned. No single query searches more than one
  document's bytes.
- **Narrowing it** needs a proof of which invocations can reach the rename. That is left for
  a later change.

## A direct leading `..`

A direct `include!` (not inside any macro) whose one plain literal starts with `../` segments
is followed when all of these hold:

- the segments climb no higher than the checkout root;
- the rest of the path only descends;
- the path names a captured, read document of the same revision, source set and language;
- the answer searches that document;
- it is written in the probed document itself, not in included text.

A captured document's directory is a real directory, since capture never walks a symbolic
link, so its parent is real too. Any other `..` is a gap, as before (`link/../piece.rs`).

`toolVersion` is unchanged: no input, output shape or catalog text changes, only which
documents an answer counts and names.
