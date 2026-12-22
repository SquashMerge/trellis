# Amendment (#1738): name and call probes skip literals, comments and format text

- **Issue:** [#1738](https://github.com/SquashMerge/trellis/issues/1738)
- **Owner ruling:** the owner directed on 2026-12-17 to "start filling in 'partial' gaps and leaving agents less unsure of our evidence"; [#1738](https://github.com/SquashMerge/trellis/issues/1738) is the high-priority 0.3 item for the probe's spurious matches
- **Date:** 2026-12-17
- **Ratification:** Ratified by the supervisor on 2026-12-19 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-17 direction to fill partial gaps, and keeps every probe sound (five review rounds)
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
- **Literals in proved known macros.** String and character literals are skipped only where
  every macro invocation around them in the region is a proved macro from a closed list:
  - **std and core format and assertion macros:** `format!`, `print!`, `println!`, `eprint!`,
    `eprintln!`, `write!`, `writeln!`, `format_args!`, `panic!`, `unreachable!`, `todo!`,
    `unimplemented!`, `assert!`, `assert_eq!`, `assert_ne!` and the `debug_assert` forms;
  - **std and core data macros:** `concat!`, `stringify!`, `env!`, `option_env!`,
    `include_str!`, `include_bytes!`, `line!`, `file!`, `column!`, `module_path!`, `cfg!`,
    `compile_error!`, `matches!`, `vec!`, `dbg!`;
  - **conventional ecosystem macros:** `json!` (`serde_json`), `anyhow!`, `bail!`, `ensure!`
    (`anyhow`), `trace!`, `debug!`, `info!`, `warn!`, `error!` (`log` or `tracing`),
    `event!` (`tracing`), `params!` and `named_params!` (`rusqlite`), and `proptest!`,
    `prop_assert!`, `prop_assert_eq!`, `prop_assert_ne!`, `prop_assume!` and `prop_oneof!`
    (`proptest`).

  A listed macro is proved in two cases. It may be invoked unqualified, with a name the
  document does not define or import otherwise (below). Or it may be qualified by exactly
  its own crate (`serde_json::json!`, `std::format!`). Any other qualifier
  (`helper::json!`, `$crate::format!`) makes it a user macro. A skipped literal never holds
  a call, since a literal is a literal to these macros.

  Some literals outside such a macro are skipped too:
  - A region that is one string literal is the format string of a Decision 0019 format
    macro.
  - Literals in attributes, `macro_rules!` bodies and `matches!` patterns are skipped; a
    derive or attribute macro that reads them is the stated `procMacros` limit.

    *Amended by [#1813: helper-attribute strings hold the names they spell](1813-helper-attribute-literals.md).*
- **Identity.** Each `use` item is read as a tree, through nested braces, `self`, `as`
  and globs, and each leaf path is judged by its own root. A listed name, or `include`, is
  unproved when invoked unqualified in a document that:
  - defines it with `macro_rules!`;
  - or imports it through a leaf whose root is not one of its own crates
    (`use crate::…::json`, `use {core::mem, helper::json};`).

  A document **proves no listed macro or `include!` at all**, qualified or not, in two cases.

  It rebinds a name this scan reads:
  - it declares a module named like a known crate (`mod serde_json`, `mod std`);
  - a `use` leaf brings in a known crate's name other than as the crate itself
    (`use crate::shims::serde_json;`, `use {core::mem, helper::serde_json};`);
  - or it renames anything to a known crate or listed name (`use helper as serde_json;`,
    `extern crate helper as log;`, `use pass as json;`).

  Or it has an item this scan cannot read whole:
  - a `use` whose `;` is not within 4 KiB, or whose tree has a token or shape it does not
    know;
  - a `#[macro_use]` whose next item is not found, or is an `extern crate` from outside the
    known crates.

  Then every invocation there is a user macro, every lone format string is code, and the
  document is not clean for what it includes. The known crates are `std`, `core`, `alloc`,
  `serde_json`, `log`, `tracing`, `anyhow`, `rusqlite` and `proptest`. The whole document
  text is read for this, with comments and literals blanked. A lone format string is
  otherwise code only when the document invokes an unproved format macro name.
- **Any other macro** is a user macro, a `macro_rules!` of the same document included. It
  may emit any call, forward a literal to `include!`, or concatenate it into an identifier.
  - **Calls inside a declaration:** the invocation itself, and every literal in it, could
    hold a call, even with no `(` in its token tree (`relay! { target }`).
  - **Names and references:** every string literal in it could hold any name. Its other text
    is matched by name.

  *Amended by [#1788: literal-inert local macros and qualified ecosystem macros](1788-inert-macro-literals.md): a same-document `macro_rules!` that cannot turn a literal into code, and `tokio`, `futures`, `tracing`, `log` and `anyhow` macros qualified by their crate, keep literals as literals; a keyword before `!` is the operator; `macro_use` outside an attribute is an identifier; a document where a macro could generate a binding proves nothing; and a `mod` a macro could emit holds any name.*
- **The built-in `include!`** (proved as above, with `std` or `core` as its crates) compiles
  another file's text in place. Its literal is a path, so the name test cannot see what it
  brings in.
  - **Inside a declaration**, it is always a gap for the declaration's outgoing calls: an
    included call is measured under the included document, never under the declaration.
  - **For names and references**, it is looked up only when its whole argument is one plain
    string literal (ordinary without escapes, or raw) and the path only descends: no `..`
    segment, since rustc resolves `..` through the file system, where a symbolic link may lead
    elsewhere than the lexical path. The path, joined to the including document's directory,
    must name a captured, read document of the same revision, source set and language. Then
    the include could hold the site only where that document's whole text could spell it,
    measured parts included. The text is scanned with these same rules, its own `include!`s
    followed. An included file is expanded in its includer's scope. So its own bindings
    count only when the includer proves every name it could use (no unproved name and
    nothing rebound); otherwise nothing in the included text is proved. Its measured occurrence may have another owner, role or count than the
    included one, so the text, not the measurement, decides. Only then is the path literal
    blanked.
  - **Bounds.** What each target could spell is computed once per answer, remaining depth
    and inherited scope, so a probe never walks the include tree. Each distinct child is
    merged into its parent once. The walk goes at most 4 edges deep, looks up at most 64
    targets (found or not), reads at most 8 MiB, and merges at most 16,384 words in all, and
    checks the answer's deadline at each lookup and merge.
    Past any bound, and for a computed path (`concat!(env!("OUT_DIR"), …)`), a path with
    `..`, outside the checkout or not captured, the `include!` is a gap.

  *Amended by [#1802: include-capable gaps and a direct leading `..`](1802-include-signals.md): an `include!` inside another macro's tokens or a `macro_rules!` body, the word `include` handed to a macro, a macro named `include` that is not the built-in, `$m!`, and every rename of `include` anywhere in the revision hold any name; a direct literal's leading `..` is followed to a searched document.*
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

**Known limit:** a listed or crate name brought in from another document without a `use` or
`mod` in this one is not seen: a `#[macro_use] mod` whose module shadows it, or a glob or
crate-level re-export.

So:

- **A call of a name** (incoming calls, caller graphs) skips comments and skipped literals.
  Only the rest of the region is searched for the name, with #1674's identifier-boundary and
  other-spelling rules, plus the `include!` and user-macro string rules above.
- **A call inside a declaration** (outgoing calls, callee graphs) needs a `(` outside
  comments and skipped literals, an `include!`, a user macro invocation, or a literal kept as
  code.
- **A reference of a name** (incoming references, #1684) skips comments, and skipped
  character literals and the text of skipped string literals, but keeps the inside of each
  `{…}` placeholder: an implicit capture (`{NAME}`) or a width or precision (`{:WIDTH$}`)
  may name a `const` or `static` in scope. Escaped braces (`{{`, `}}`) are text. This applies
  to every skipped string literal, not only recorded format strings, since a known macro may
  pass a literal on to a format macro. As in Decision 0019 item 4, a non-raw literal is
  judged by its decoded value, so `"\x7bNAME}"` holds the capture `NAME`; one whose escapes
  do not decode is kept whole. A match inside a placeholder is reported at the placeholder's
  `{`, on that line, whatever line continuations come before or inside it.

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
answers went from 901 gap documents to 549: `mcp/events.rs::error` 224 → 52,
`scip_vocab.rs::path` 295 → 172, `producer_profiles.rs::Target::name` 271 → 118,
`Store::status` 82 → 52, `SourceRow::check` 23 → 35, `SourceDir::open` 4 → 30,
`EvidenceResponse::source_at` 2 → 30, and `read_frame` and `map_ordered` 0 → 30. The caller
graphs of `map_ordered`, `callee_gaps` and `read_frame` went 0 → 30. The
`tests/daemon/cli.rs` format capture is gone.

- **Every name answer counts about 29 documents.** Most hold a string literal in a user or
  unlisted ecosystem macro (`tokio::select!`, the repository's own `selected_ensure!` and
  test macros), any of which could forward it to `include!`. A few prove no macro because of
  an import this scan reads as unproved.
- **One fixture** counts for its `include!(concat!(env!("OUT_DIR"), "/generated.rs"))`.
- **`build.rs`** counts only for the names its included `build/*.rs` files spell.
- **Everything else** holds the name in real code inside `json!`, `matches!` or user macros
  (#1739).

Recovering those documents needs a proved identity for more macros, or a resolution of user
macros' bodies, which this reader does not have.

`toolVersion` is unchanged: no input, output shape or catalog text changes,
only which documents an answer counts and names.
