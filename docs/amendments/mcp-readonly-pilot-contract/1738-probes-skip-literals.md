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
- **Character and byte literals** never hold a site. A lifetime or label is not a
  literal.
- **String and character literals in known macros** never hold a call. A literal is
  skipped only where every macro invocation around it in the region is on a closed list:
  - **std and core format and assertion macros:** `format!`, `print!`, `println!`, `eprint!`,
    `eprintln!`, `write!`, `writeln!`, `format_args!`, `panic!`, `unreachable!`, `todo!`,
    `unimplemented!`, `assert!`, `assert_eq!`, `assert_ne!` and the `debug_assert` forms;
  - **std and core data macros:** `concat!`, `stringify!`, `env!`, `option_env!`,
    `include_str!`, `include_bytes!`, `line!`, `file!`, `column!`, `module_path!`, `cfg!`,
    `compile_error!`, `matches!`, `vec!`, `dbg!`;
  - **conventional ecosystem macros, by name:** `json!`, `anyhow!`, `bail!`, `ensure!`, and
    the `log` and `tracing` macros `trace!`, `debug!`, `info!`, `warn!`, `error!` and
    `event!`.

  A macro is known by its last path segment. A region that is one string literal is the
  format string of a Decision 0019 format macro, and is skipped too. Literals in attributes
  are skipped; a derive or attribute macro that reads them is the stated `procMacros` limit.
  In **any other macro invocation**, a user `macro_rules!` included, literals stay code:
  such a macro may forward a literal to `include!`, or (unstably) concatenate it into an
  identifier. A known macro nested inside another macro does not make that macro's literals
  safe.
- **Shadowing.** If the document defines a `macro_rules!` with a name from the list, that
  name loses its place on the list in the document. If the shadowed name is a format macro,
  lone format-string regions in the document stay code too.
- **Two constructs make code from a literal wherever they appear:**
  - **`include!`**, by any path (`include!`, `std::include!`, `::core::include!`), compiles
    another file's text in place. Its literal is a path, so no name test can see the calls it
    brings in. An `include!` whose whole argument is one plain string literal (ordinary
    without escapes, or raw) is resolved against the including document's directory, as
    rustc does. It is looked up only when the path stays inside the checkout and names a
    selected document of the same revision, source set and language that the answer also
    searches. Then the included text is that document's text, whose measured sites the
    answer already counts, so the `include!` could hold a site only where that document's
    own unmeasured source could. That document is probed with the same probe, following its
    own `include!`s up to four deep. Any other `include!` could hold any call or reference,
    as a whole-record probe does, wherever the name test would look. That covers a computed
    path such as `concat!(env!("OUT_DIR"), …)`, a path outside the checkout, a file the index
    does not capture or the answer does not search, and nesting beyond four.
    `include_str!` and `include_bytes!` bring in data, not code.
  - **`${concat(…)}` and `concat_idents!`** (both unstable) build identifiers from literals
    and other tokens. A document whose opaque regions use either keeps every literal in all
    its regions as code.

  **Known limit:** a `macro_rules!` in *another* document that shadows a name on the list
  is not seen. Shadowing std macro names across files is very rare.
- **Everything else is code.** That includes the name of a `name = value` format argument:
  the extractor recognizes `format!` and its kin by path, so a bare `format!` may be a user
  `macro_rules!` that calls the name.
- **Uncertainty is code.** Wherever the scan cannot be sure of a token boundary, it stops,
  and the rest of the region stays code. That covers a literal or comment it cannot close, a
  `'` that is neither a well-formed character literal nor an ASCII lifetime, and a word (a
  raw identifier such as `r#r` included) directly before a quote, unless the word is a
  literal prefix (`b`, `c`, `r`, `br`, `cr`, or `b` before a byte literal). A false `partial`
  is safe; a false `complete` is not.

So:

- **A call of a name** (incoming calls, caller graphs) skips comments and skipped literals. Only the
  rest of the region is searched for the name, with #1674's identifier-boundary and
  other-spelling rules.
- **A call inside a declaration** (outgoing calls, callee graphs) needs a `(` outside
  comments and skipped literals.
- **A reference of a name** (incoming references, #1684) skips comments, and skipped
  character literals and the text of skipped string literals, but keeps the inside of each `{…}`
  placeholder: an implicit capture (`{NAME}`) or a width or precision (`{:WIDTH$}`) may
  name a `const` or `static` in scope. Escaped braces (`{{`, `}}`) are text. This applies
  to every skipped string literal, not only recorded format strings, since a known macro may
  pass a literal on to a format macro. As in Decision 0019 item 4, a non-raw literal is
  judged by its decoded value, so `"\x7bNAME}"` holds the capture `NAME`; one whose escapes
  do not decode is kept whole.

A capture never makes a call, so the call probes skip format strings whole unless the
format macro's name is shadowed. Decision 0019
still records format strings with captures, and argument names, as gaps. Their
reference coverage is unchanged, and the producer may still prove them (#1684).

## Effect

On the hard2 benchmark corpus, a model that skipped format strings, and string literals and
comments inside opaque regions, took the call probes' gap documents from 561 to 52 across
the 18 answers agents saw with `gapDocuments > 0`. The caller graph of `map_ordered` went from
134 to 12–14. Those figures predate the exceptions above.

With these rules, on this repository at `ac89885a` (native index only), nine incoming-calls
answers went from 901 gap documents to 314: `mcp/events.rs::error` 224 → 28,
`scip_vocab.rs::path` 295 → 156, `producer_profiles.rs::Target::name` 271 → 94,
`Store::status` 82 → 25, `SourceRow::check` 23 → 6, `SourceDir::open` 4 → 1,
`EvidenceResponse::source_at` 2 → 2, and `read_frame` and `map_ordered` 0 → 1. The
`tests/daemon/cli.rs` format capture is gone.

- **Resolved includes.** The `include!`s of `build.rs`, `src/extractor_inputs_tests.rs` and
  `src/semantic_join_inputs_tests.rs` name measured documents whose own unmeasured source
  does not hold these names, so they no longer count.
- **The one remaining include.** It is
  `include!(concat!(env!("OUT_DIR"), "/generated.rs"))` in a test fixture, a computed path,
  and it counts for every name: the 1 in `read_frame`, `map_ordered` and the three caller
  graphs (0 before).
- **Everything else** holds the name in real code inside `json!`, `matches!` or user macros
  (#1739), or in a literal in a user macro.

`toolVersion` is unchanged: no input, output shape or catalog text changes,
only which documents an answer counts and names.
