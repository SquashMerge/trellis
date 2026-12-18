# Amendment (#1738): name and call probes skip literals, comments and format text

- **Issue:** [#1738](https://github.com/SquashMerge/trellis/issues/1738)
- **Owner ruling:** the owner directed on 2026-12-17 to "start filling in 'partial' gaps and leaving agents less unsure of our evidence"; [#1738](https://github.com/SquashMerge/trellis/issues/1738) is the high-priority 0.3 item for the probe's spurious matches
- **Date:** 2026-12-17
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [#1674 probes](1674-answer-completeness.md#probes), [#1684 reference coverage](1684-producer-references-in-native-gaps.md#reference-coverage)

#1674's probes matched a name anywhere in an opaque region. In an opaque Rust region,
which is a whole macro invocation, attribute or token tree, a `matches!` pattern and
guard, a format string or a format argument's name (Decision 0019), they now look only
where measuring the region as Rust could find a site. Nothing else changes: not which
regions are unmeasured, the whole-document and unread fallbacks, other languages, the
find probe (`Probe::Contains`), outgoing references' owner overlap, or any stored fact.

## What a probe reads in an opaque Rust region

The region is scanned as Rust tokens from its start. Every gap is a whole syntax node,
or a run of whole tokens, so it starts at a token.

- **Comments** (line, block, nested block and doc comments) never hold a site.
- **Literals in known macros.** String and character literals are skipped only where every
  macro invocation around them in the region is on a closed list:
  - **std and core format and assertion macros:** `format!`, `print!`, `println!`, `eprint!`,
    `eprintln!`, `write!`, `writeln!`, `format_args!`, `panic!`, `unreachable!`, `todo!`,
    `unimplemented!`, `assert!`, `assert_eq!`, `assert_ne!` and the `debug_assert` forms;
  - **std and core data macros:** `concat!`, `stringify!`, `env!`, `option_env!`,
    `include_str!`, `include_bytes!`, `line!`, `file!`, `column!`, `module_path!`, `cfg!`,
    `compile_error!`, `matches!`, `vec!`, `dbg!`;
  - **conventional ecosystem macros, by name:** `json!`, `anyhow!`, `bail!`, `ensure!`, the
    `log` and `tracing` macros `trace!`, `debug!`, `info!`, `warn!`, `error!` and `event!`,
    `rusqlite`'s `params!` and `named_params!`, and `proptest`'s `proptest!`,
    `prop_assert!`, `prop_assert_eq!`, `prop_assert_ne!`, `prop_assume!` and `prop_oneof!`.

  A macro is known by its last path segment. A skipped literal never holds a call, since a
  literal is a literal to these macros.

  Some literals outside such a macro are skipped too:
  - A region that is one string literal is the format string of a Decision 0019 format
    macro.
  - Literals in attributes, `macro_rules!` bodies and `matches!` patterns are skipped; a
    derive or attribute macro that reads them is the stated `procMacros` limit.
- **The document's own macros.** A `macro_rules!` the document defines and does not also
  import (a one-segment `use name;` re-exports it, which is not an import) is trusted like a listed macro when every definition of it there is transparent.
  Its body must not say `include` or `concat`, and every macro it invokes must be a trusted
  listed one. A declarative macro can turn a literal into code only through another macro,
  so the literals it is given stay literals.
- **Identity.** A listed name loses its place on the list in a document if the document:
  - defines it with `macro_rules!`;
  - imports it from outside `std`, `core`, `alloc`, `serde_json`, `log`, `tracing`,
    `anyhow`, `rusqlite` and `proptest` (`use crate::…::json`), or renames anything to it
    (`use pass as json;`);
  - or brings in a crate's macros with `#[macro_use] extern crate` from outside those crates,
    which takes every listed name off the list.

  The whole document text is read for this. If a format macro's name is off the list, lone
  format-string regions in the document stay code too.
- **Literals in any other macro** (a user `macro_rules!` included) stay code, because such a
  macro may forward a literal to `include!` or concatenate it into an identifier:
  - **calls inside a declaration:** every such literal could hold a call, since the macro
    could make one from it;
  - **names and references:** a literal given straight to such a macro that could be a file
    path (not empty, no whitespace or control byte, with a `.` or `/`) could hold any name.
    Any other literal is matched by name.
- **`include!`**, by any path (`include!`, `std::include!`, `::core::include!`), compiles
  another file's text in place. Its literal is a path, so the name test cannot see what it
  brings in.
  - **Inside a declaration**, an `include!` is always a gap for its outgoing calls: an
    included call is measured under the included document, never under the declaration.
  - **For names and references**, an `include!` is looked up when its whole argument is one
    plain string literal (ordinary without escapes, or raw).
    - The path is resolved against the including document's directory, as rustc does.
    - It names a captured, read document of the same revision, source set and language.
    - Then the include could hold the site only where that document's whole text, measured
      parts included, could, scanned with these same rules and following its own
      `include!`s. Its measured occurrence may have another owner, role or count than the
      included one, so the text, not the measurement, decides.
  - **Bounds.** Each target is read once per answer, at most 4 deep, 64 documents and 8 MiB
    in all, under the answer's deadline. Past any bound, and for a computed path
    (`concat!(env!("OUT_DIR"), …)`), a path outside the checkout, or a file that is not
    captured, the `include!` is a gap.
  - **`include_str!` and `include_bytes!`** bring in data, not code.
- **`${concat(…)}` and `concat_idents!`** (both unstable) build identifiers from literals and
  other tokens. A document whose opaque regions use either keeps every literal in all its
  regions as code.
- **Everything else is code.** That includes the name of a `name = value` format argument:
  the extractor recognizes `format!` and its kin by path, so a bare `format!` may be a user
  `macro_rules!` that calls the name.
- **Uncertainty is code.** Wherever the scan cannot be sure of a token boundary, it stops,
  and the rest of the region stays code. That covers a literal or comment it cannot close, a
  `'` that is neither a well-formed character literal nor an ASCII lifetime, and a word (a
  raw identifier such as `r#r` included) directly before a quote, unless the word is a
  literal prefix (`b`, `c`, `r`, `br`, `cr`, or `b` before a byte literal). A false `partial`
  is safe; a false `complete` is not.

**Known limits:**
- A listed name brought in from another document without a `use` in this one is not seen:
  a `#[macro_use] mod` whose module shadows it, or a glob or crate-level re-export.
- A user macro that forwards to `include!` a literal naming an extensionless file in the
  same directory, or a literal it takes apart from a known macro's tokens
  (`user!(format!("x.rs"))`).
- A user macro defined in another document is never transparent, so its literals stay code
  even when it only passes them on.

So:

- **A call of a name** (incoming calls, caller graphs) skips comments and skipped literals.
  Only the rest of the region is searched for the name, with #1674's identifier-boundary and
  other-spelling rules, plus the `include!` and path-literal rules above.
- **A call inside a declaration** (outgoing calls, callee graphs) needs a `(` outside
  comments and skipped literals, an `include!`, or a literal kept as code.
- **A reference of a name** (incoming references, #1684) skips comments, and skipped
  character literals and the text of skipped string literals, but keeps the inside of each
  `{…}` placeholder: an implicit capture (`{NAME}`) or a width or precision (`{:WIDTH$}`)
  may name a `const` or `static` in scope. Escaped braces (`{{`, `}}`) are text. This applies
  to every skipped string literal, not only recorded format strings, since a known macro may
  pass a literal on to a format macro. As in Decision 0019 item 4, a non-raw literal is
  judged by its decoded value, so `"\x7bNAME}"` holds the capture `NAME`; one whose escapes
  do not decode is kept whole.

A capture never makes a call, so the call probes skip format strings whole unless the format
macro's name is off the list. Decision 0019 still records format strings with captures, and
argument names, as gaps. Their reference coverage is unchanged, and the producer may still
prove them (#1684).

## Effect

On the hard2 benchmark corpus, a model that skipped format strings, and string literals and
comments inside opaque regions, took the call probes' gap documents from 561 to 52 across
the 18 answers agents saw with `gapDocuments > 0`. The caller graph of `map_ordered` went from
134 to 12–14. Those figures predate the exceptions above.

With these rules, on this repository at `ac89885a` (native index only), nine incoming-calls
answers went from 901 gap documents to 319: `mcp/events.rs::error` 224 → 28,
`scip_vocab.rs::path` 295 → 159, `producer_profiles.rs::Target::name` 271 → 96,
`Store::status` 82 → 25, `SourceRow::check` 23 → 6, `SourceDir::open` 4 → 1,
`EvidenceResponse::source_at` 2 → 2, and `read_frame` and `map_ordered` 0 → 1. The caller
graphs of `map_ordered`, `callee_gaps` and `read_frame` went 0 → 1. The
`tests/daemon/cli.rs` format capture is gone.

- **The 1 in the small answers** is a test fixture's
  `include!(concat!(env!("OUT_DIR"), "/generated.rs"))`, a computed path.
- **`build.rs`** counts only for the names its included `build/*.rs` files spell (`error`,
  `path`, `name`).
- **Everything else** holds the name in real code inside `json!`, `matches!` or user macros
  (#1739).

`toolVersion` is unchanged: no input, output shape or catalog text changes,
only which documents an answer counts and names.
