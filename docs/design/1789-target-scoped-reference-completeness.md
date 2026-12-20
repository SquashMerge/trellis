# Design note: target-scoped reference completeness (#1789)

**Status:** Proposed, for design review before any code (owner rule, 2026-12-19: soundness
work gets a reviewed design note first). No product code and no contract text are in this
change. The draft amendment is in [section 11](#11-contract); it is written into
`docs/amendments/` with the build, after this note is reviewed.

**Depends on #1788.** Its design note, `docs/design/1788-inert-macro-literals.md` on branch
`design/1788-inert-macros`, is being written at the same time and has no pull request yet. It
decides which literals in local and ecosystem macros stop counting. This note reuses that
literal classification unchanged (see [section 3](#3-the-probe-over-uncovered-text)), so the
literal rules land in one place for calls and references.

## Problem

Since #1688 (PR #1730), file-level references report a `completeness` summary. On a Rust
checkout, the inbound relations (Explore `in` and observed `users`) are never `complete`.
Two of the summary's terms don't depend on the target at all:

1. **`gapDocuments`.** Every searched Rust document with an opaque token tree that no producer
   region proves is a gap, for every target: about 693 documents on the benchmark corpus.
   #1688 deliberately used no name test, because an alias need not spell its destination
   (`use crate::facade::Renamed` maps to a file that declares `Original`).
2. **`unprovenSites`.** Every measured site in S with a residual is unproven for every target,
   since an unresolved site "could reach any destination". On this repository's current index,
   `src/` alone has 868 unresolved sites. So even with no gap documents, no inbound answer
   could be `complete`.

The gap set is the same for every target, so it tells an agent nothing. Agents fall back to
grep, at about 0.6–0.9M tokens per run.

When #1688 was reviewed, Prime set the condition for any future name shortcut: *it needs to
prove its spellings cover the resolver at the selected pin, and fall back when they do not.*
This note is that proof. It defines the target's name set, shows that every way a site can
reach the target spells something in that set, and falls back to #1688's behaviour wherever
the set can't be bounded.

## Decisions proposed

1. **Inbound gaps are target-scoped.** An uncovered region of a searched document counts only
   when the [reference probe](#3-the-probe-over-uncovered-text) finds something in it that
   could reach M: a name in the target's name set N(M), or one of a few name-free shapes.
2. **N(M) is closed under every renaming the resolver and the producer follow.** That covers
   declared names, module and crate names, macro names, names declared inside M's own opaque
   text, and every alias chain, with no edge limit. When N(M) can't be bounded, the answer
   falls back to #1688's behaviour ([section 2](#2-the-targets-names-nm)).
3. **Two probe modes per document.** **Path mode** applies where no producer covers the
   document, so its only possible sites are native `references:v2` sites, which are always
   paths. **Occurrence mode** applies where a producer covers it, so any identifier could be a
   site ([section 1](#1-what-a-hidden-site-must-spell)).
4. **Inbound unproven candidates are target-scoped by the same test.** A residual or
   unresolved measured site is in M's relation only if its pinned spelling passes the probe
   ([section 4](#4-measured-unproven-sites)). This revisits an owner-reviewed #1688 rule, so it
   is flagged for owner confirmation.
5. **Outbound relations, other languages and unread sources are unchanged**
   ([sections 6](#6-outbound-relations-unchanged) and [7](#7-non-rust-documents-and-whole-document-causes)).
6. **An option for the owner, V:** private names count only inside the module subtree where
   they are visible. It rests on the checkout compiling, as #1210 and #1223 already do. It is
   the biggest precision lever in occurrence mode ([section 2.4](#24-option-v-visibility)).
7. **No output shape changes, and `toolVersion` is unchanged.** Only which documents and sites
   are counted changes, and the `note` text when the probe falls back.

## 1. What a hidden site must spell

### Sites in the relation

A Rust site of the file-level relation is one of these:

- **A native `references:v2` site.** Native extraction records `use` leaves (`import`),
  qualified paths (`scoped_identifier`, `scoped_type_identifier`), and #1271 reach sites
  (`#[path]` modules, `include!`, Cargo path dependencies). An unqualified identifier is never
  a native site: the `use` that brought it in is the site.
- **A #1684 producer reference.** It can sit at any occurrence. The installed index's
  rust-analyzer sites include bare names such as `IndexPin` (a type) and `diagnostic` (a
  method call), so fields, methods and variants count too.

### The covering claim

Take a site in a searched document S whose resolution, by either evidence source, reaches a
file in M. Then at least one of these holds:

- **A segment names something in M.** Some segment, or for a producer site the occurrence
  itself, spells a name in N(M). Resolution reaches M at the first segment whose binding is
  an item or module of M. That segment spells the binding's declared name, or an alias of it
  introduced by `as` somewhere along the chain. Globs and re-exports without `as` keep the
  name.
- **It is name-free.** It is a glob (`…::*`), a path made only of keywords (`super`, `self`,
  `crate`, `$crate`, `Self`), a bare `Self`, or a tuple-field access (`.0`).
- **It is a reach site** whose path names a file of M.

The rest of the design makes each of these checkable over text that was never measured.

### Two probe modes

| Mode | Applies to a document when | A name counts where |
| --- | --- | --- |
| **Path** | Its language has no selected producer at the answer's basis, or the producer has no requested, selected, `complete` or `partial` coverage tuple for it. Then no producer site can exist there, so its sites are native, and native sites are paths. | Next to `::`, inside a `use` or `extern crate` run, or anywhere inside a user macro, a non-inert attribute or a `macro_rules!` body (a macro can paste any token into a path) |
| **Occurrence** | A producer covers the document, including a historical projection (#620). | Anywhere outside comments and skipped literals |

#1684's settlement runs first, unchanged. A native gap that a fresh, exact producer region
proves is already discharged, and the probe never sees it.

## 2. The target's names N(M)

N(M) is computed once per answer, from the admitted snapshot at the answer's pin. For a
directory or app target, it is the union over M's files.

### 2.1 What goes in

| Source | Names added |
| --- | --- |
| **Declarations** | Every native declaration owned by a document of M that another file can name: modules, types, traits, functions, methods, constants and statics, fields and variants, type aliases. Parameters, type parameters, local variables and anonymous functions are left out, since another file can't name them. |
| **Module names** | The `mod` item names that bind each file module of M, taken from the resolver's module tree. That includes `#[path]` modules, whose name need not be the file stem. The file stem is always added. |
| **Unbound modules** | When a file module of M has no proved `mod` binding, its `mod` item may be hidden in an opaque region (`cfg_if! { … mod imp; }`). Then every identifier after a `mod` token in any opaque region of the checkout is added. |
| **Crate names** | For a crate root in M: the package name with `-` as `_`, the `[lib] name`, and every dependency key that renames the package in a member manifest. |
| **Macros** | Every `macro_rules!` and `macro` name defined in M's text, and every `#[proc_macro_derive(Name)]`, `#[proc_macro]` and `#[proc_macro_attribute]` name in M. |
| **M's opaque text** | Every identifier in M's own uncovered regions. Items that `thread_local!`, `cfg_if!`, `bitflags!`-style or user macros declare there are spelled only there. |
| **Item macros in M** | For each user `macro_rules!` macro invoked in item position in M (module, impl or trait level): every identifier in every checkout definition of that macro name. |
| **Included text** | For an `include!` in M that #1738's rules prove: every identifier in the included text. Otherwise, N(M) is open. |

### 2.2 Alias closure

Repeat until nothing changes:

- **Imports:** `use P as A` and `pub use P as A`, at any visibility and in any document, where
  a segment of P is in N(M). This adds A. Measured imports come from the resolver's import
  table (`Import.alias`).
- **Extern crates:** `extern crate c as A`, where c is in N(M). This adds A.
- **Type aliases:** `type A = T`, where T spells a name in N(M). This adds A, for `Self`
  ([section 3](#3-the-probe-over-uncovered-text)) and for producers that resolve through an
  alias.
- **Hidden aliases:** in any opaque region of any Rust document, an `X as A` token run inside
  a `use` or `extern crate` run, or anywhere inside a user macro invocation or definition,
  where X is in N(M). This adds A. `as` inside a proved known macro is a cast or a qualified
  path, and adds nothing.
- **Metavariables:** a hidden alias whose right side is a metavariable (`Original as $n`)
  makes N(M) open. One whose left side is a metavariable (`$p as A`) adds A.

The closure has **no edge limit**. `references:v2` follows four import edges, but a producer
follows any number, and the same closure has to cover both.

### 2.3 When N(M) is open

N(M) can't be bounded when M declares names that no text spells. Then the answer falls back to
#1688's rules: every uncovered region in S counts, and every residual site is unproven. The
`note` says why. N(M) is open when:

- M uses `paste!`, `concat_idents!` or `${concat(…)}`, or a user macro it invokes in item
  position uses one in its body.
- M has a `#[derive]` that isn't on a closed list of derives that add no nameable item: the
  std derives (`Debug`, `Clone`, `Copy`, `PartialEq`, `Eq`, `PartialOrd`, `Ord`, `Hash`,
  `Default`), serde `Serialize` and `Deserialize`, clap `Parser`, `Args`, `Subcommand` and
  `ValueEnum`, and thiserror `Error`. A derive such as `Builder` declares `FooBuilder` in M,
  which nothing spells.
- M has an attribute macro outside the built-in inert list (`#[cfg]`, `#[test]`, `#[allow]`
  and the rest of the rules.md list), and outside the proved `#[tokio::main]`,
  `#[tokio::test]` and `#[async_trait]`.
- M invokes, in item position, a macro other than `macro_rules!`, `thread_local!` or a user
  `macro_rules!` macro whose checkout definitions are all readable.
- M has an `include!` that #1738's rules don't prove.
- A budget in [section 8](#8-bounds) is spent.

This repository's sample had one open target in 120 (an item-position macro). Derives on the
closed list are the common case here.

**To check at build time:** whether rust-analyzer resolves a call of a derived trait method
(`x.clone()` on a type that derives `Clone`) to the trait's declaration or to the deriving
file. If it resolves to the deriving file, each closed-list derive also adds its trait's method
names (`clone`, `fmt`, `eq`, `hash`, `serialize`, …) to N(M). A fixture decides this before
the closed list ships.

### 2.4 Option V: visibility

On a checkout that compiles, a private item of M can be named only inside M's own module
subtree: the file module, its inline modules, and its descendant file modules as the
resolver's module tree proves them. Option V narrows the probe to match:

- **Private names** count only in documents of that subtree.
- **Restricted names** (`pub(super)`, `pub(in path)`) count where #1209 says they are
  visible.
- **`pub(crate)` names** count in their own crate.
- **`pub` names** count everywhere.

A document whose module parent isn't proved is treated as inside every subtree. Names added by
aliases take the alias's visibility. Names from M's opaque text or from macro bodies count
everywhere.

V is the largest precision gain in occurrence mode, because common field and method names
(`path`, `name`, `kind`, `id`) are what match there ([section 9](#9-expected-effect)). It rests
on the same assumption as the #1210 and #1223 rulings ("on a checkout that compiles"). That is
why it is a separate owner decision. Without V, the design is sound for non-compiling code
too.

## 3. The probe over uncovered text

The probe reuses #1738's token scanner, with its rules for comments, uncertain token
boundaries, macro identity and rebinding, `include!` resolution and its bounds, the concat
rules, and the brace-anchored placeholder samples. For literals it applies #1788's
classification as #1788 settles it. A literal that #1738 or #1788 treats as able to hold any
name (one in an unproved user macro, say) still counts for every target. What a reference
probe adds:

| In uncovered text | Counts for M when |
| --- | --- |
| An identifier | It is a name in N(M), under #1674's identifier boundary and other-spelling rules (Kelvin sign, non-ASCII). In path mode, only at a place the mode table allows. `r#name` matches `name`. |
| A glob: `::*`, or a `*` in a `use` run | Always. A private glob's targets depend on names spelled elsewhere in its scope, and a re-exporting glob passes names on unchanged. |
| A path of keywords only (`super::super`, `crate`, `self`, `$crate`) | Always. |
| `Self` | The region lies in an impl whose header spells a name in N(M), or in a trait of M, or the enclosing impl or trait can't be read from the native declarations. |
| `.` then a decimal integer, after an identifier, `)`, `]` or `?` | Occurrence mode only, when M declares a tuple struct or tuple variant. |
| A user macro invocation | Its own text matches by the rules above, or any checkout `macro_rules!` definition of that name matches, or the macro has no readable checkout definition and its literals are kept by #1738 or #1788. A definition counts **even when its document is outside S**: a producer can attribute a site that the body spells to the invocation. |
| A built-in inert attribute (the rules.md list: `cfg`, `cfg_attr` predicates, `test`, `allow` and the other lints, `doc`, `inline`, `repr`, `must_use` and the rest) | Never, except that `derive(…)` paths match M's derive-macro names, and in occurrence mode a `doc` attribute or doc comment is matched by name, since an intra-doc link may resolve. |
| Any other attribute (derive helpers, attribute macros) | By name anywhere in it, **its string literals included**. `#[serde(with = "crate::codec")]` names a path in a literal. This differs from #1738, which skips attribute literals and calls a derive that reads them the `procMacros` limit. File-level references have no such limit, so they keep the literal. |
| A proved `include!` | Its target is a document of M (a reach site), or its included text matches by #1738's include rule. An unproved `include!` counts always, as in #1738. |
| `#[path = "…"]` inside a macro's token tree | Its literal sits in a user macro, so #1738's keep-the-literal rule already makes it count. |

A gap document's sample is its first matching place, as in #1674, not its first uncovered
place. Its cause code is unchanged.

### What the probe can and can't prove absent

| Reference kind | Proved absent when the text doesn't spell it? |
| --- | --- |
| Qualified paths `a::b::Target`, `use` imports and leaves | Yes, by the segment that reaches M |
| `use … as` renames, re-export aliases, `extern crate … as` | Yes, through the closure, hidden aliases included |
| Glob imports and glob re-exports | No. Any glob counts. |
| Trait method references through generic bounds (`t.run()` with `T: Tr`) | Yes. The method's name is declared in M when the trait is in M; a concrete impl method in M is declared in M too. |
| Types inside macros (`vec![Original; 3]`, `PhantomData::<Original>`) | Yes, by name |
| Items macro-generated in M | Yes when N(M) is closed ([section 2.1](#21-what-goes-in)); otherwise the answer falls back |
| Derive inputs | They are measured items. Helper attributes match by name, literals included. |
| Sites a proc macro or an out-of-checkout macro hard-codes, with no spelling in the checkout | No. This is the `rustNames` limit ("macros … remain uncertain"); see [question 3](#12-questions-for-the-owner-and-supervisor). |
| Implicit uses (operators, `Deref`, `Drop`, method resolution with no spelling) | Not sites in either evidence source |

## 4. Measured unproven sites

#1688 counts, for an inbound answer, every residual or unresolved site in S, and every mapped
site whose targets are unproven, because it "could reach any destination". The proof in
[section 1](#1-what-a-hidden-site-must-spell) rules a site out just as well when its text is
measured. So:

- **A residual or unresolved site, or a mapped site without a current proof, whose spelling is
  read from the text at the pin** (structural sites, and producer sites that are `fresh` or
  `possiblyStale`) is in M's relation only when its spelling passes the probe in its
  document's mode.
- **A site whose spelling isn't the pinned text** (a `stale`, historical or pending producer
  site) keeps #1688's rule.
- **When N(M) is open, #1688's rule applies to every site.**

This is not the alternative the owner rejected for #1688 (leaving out unresolved sites in M's
own files). That rule dropped sites by location. This one drops a site only when a name proof
rules it out, and the two-pin facade case stays unproven, because `Renamed` is in the
closure.

**Implementation shape.** `SiteProof` keeps the site's byte range for candidates that aren't
proved (8 bytes each), and `Scope::add` takes the answer's `could_reach(document, range)`
predicate. The spelling is read from the core's captured text, which is already in memory.

## 5. Producer (SCIP) evidence and #1684

- **Settlement is unchanged.** An exact, fresh producer region proof still discharges its
  native gap before any probing. A located skip, an unlocated applicable skip, caps,
  exclusions and a stale or pending basis still block credit. Whole-document blockers still
  make the whole document uncovered, and the whole document is then probed
  ([section 7](#7-non-rust-documents-and-whole-document-causes)).
- **Recorded producer sites are already in the relation**, bound or unproven, and their
  classification is unchanged. The probe concerns only sites a producer could have emitted but
  didn't prove.
- **The mode is chosen per document, from the selected producer's coverage**
  ([section 1](#1-what-a-hidden-site-must-spell)). In a checkout without an imported producer,
  every document is in path mode.
- **#1684's own `referenceCoverage` on call lists and graphs** keeps its name probe
  (`Probe::Reference` with the declaration's name). Two refinements apply there by the same
  reasoning: keep string literals in non-inert attributes, and apply the alias closure.
  Whether they land in the same change is [question 5](#12-questions-for-the-owner-and-supervisor).

## 6. Outbound relations: unchanged

An outbound answer (`trellis_references` with sources, Explore `out`) has no target to name:
every site of its selected sources is in the relation, external destinations included. In
occurrence mode, any identifier could be a site. In path mode, a region could be ruled out
when it holds no path-shaped token. On this repository, though, only 70 of the 775 documents
with opaque regions have nothing but inert attributes in them, so that refinement is left out.
An outbound answer's gaps are also bounded by its own selected sources.

## 7. Non-Rust documents and whole-document causes

- **JavaScript, TypeScript, Python and Java** keep #1688's rules. Their sites name modules by
  specifier or package, and their aliasing (default imports under any name, namespace imports)
  needs its own name model. They have no `opaqueMacros` cause anyway.
- **A Rust document uncovered for another reason** (`syntaxError`, `walkBounds`,
  `parseBudget`, `evidenceBudget`, `extractionFailed`, `noReferenceInventory`, `other`), whose
  text was read, has its whole text probed by the same rules, as #1674 does for calls. The
  scanner works on tokens, not syntax, so parser recovery doesn't affect it.
- **Unread sources** (`oversized`, `notUtf8`, `nonRegular`) always count, as in #1674 and
  #1688.

## 8. Bounds

These follow #1762's discipline. A budget that runs out falls back to #1688's behaviour and
says so in the `note`. Only the deadline fails, with the retryable `deadline_exceeded`, never
a partial answer.

- **Declarations of M:** one grouped read. N(M) is capped at 16,384 names, #1738's merged-word
  bound.
- **Pass A (aliases, macro definitions, hidden `mod` names):** reads each selected partial or
  failed Rust document's uncovered bytes once, one document at a time, through #1674's region
  reader. The deadline is checked before each document and every 1,024 grouped rows. Caps:
  16,384 alias pairs, and 1,024 `macro_rules!` definitions or 8 MiB of definition bodies. A
  definition cap that runs out makes every user macro invocation count.
- **Closure:** each round is linear in the pairs, with the deadline checked every 1,024 pairs.
  It stops when nothing changes or the name cap is reached.
- **Pass B (the probe):** reads each searched document's uncovered bytes once more, one
  document at a time, with #1738's `include!` bounds unchanged (4 edges, 64 lookups, 8 MiB,
  16,384 merged words, a deadline check per lookup and merge).
- **Unproven sites:** spellings come from the core's captured text, with the deadline checked
  every 1,024 sites.
- **What it reads:** at most twice the revision's uncovered bytes. On this repository that is
  about 1.3 MB of opaque-region text out of 25.7 MB of Rust source. #1688 read none, but
  #1674's calls probes already read these bytes. One N(M) serves the whole answer, and
  Explore's `in` and `users` share it when M is the same.

## 9. Expected effect

This is an estimate for this repository, not a measurement: a token-level script approximates
the opaque regions, the declarations and the rules, and leans conservative. It counts fields
and parameters as declarations, and uses a crude visibility test. The sample was 120 random
single-file targets under `src/`, with the whole checkout (823 Rust documents) as S. Today
every target gets all 775 documents that have opaque regions in this approximation.

| Probe | Literal rule | p25 | Median | p75 | Max | Targets with 0 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Path mode | #1738 today | 41 | 50 | 80 | 163 | 0 |
| Path mode | after #1788 | 10 | 22 | 59 | 147 | 12 |
| Occurrence mode | #1738 today | 133 | 313 | 441 | 614 | 0 |
| Occurrence mode | after #1788 | 105 | 299 | 435 | 613 | 9 |
| Occurrence mode with V | #1738 today | 39 | 53 | 141 | 500 | 0 |
| Occurrence mode with V | after #1788 | 1 | 19 | 118 | 499 | 23 |

- **Today's literal rule sets a floor** of the 38 documents that hold a string literal in an
  unproved macro. This is #1788's problem, and the reason for the dependency.
- **In path mode** (no producer), a typical target goes from about 775 to about 22 gap
  documents after #1788, a 97% cut.
- **In occurrence mode, common field and method names dominate**: `path`, `name`, `kind`,
  `id`, `language`, `key`. Without V, about 60% of the documents remain. With V, a typical
  target keeps about 19.
- **Directory targets** have larger name sets and keep more.
- **The benchmark corpus** has a similar shape (693 partial of 740 Rust documents). It should
  see similar proportions, with the mode set by whether its producer covers each document.
- **`unprovenSites`** was not estimated; the build measures it. Without
  [section 4](#4-measured-unproven-sites), no inbound answer here can be `complete`, whatever
  the gaps.

## 10. Tests

Published-fixture tests at the MCP boundary (Explore `in` and `users`) assert `status`,
`gapDocuments`, `unprovenSites`, and the sampled `path:line`. Each test runs in path mode, and
again in occurrence mode where a producer fixture applies.

**Positive cases:**

1. **Name in no region.** M's names appear in no uncovered region, and no glob, keyword path,
   `Self` or kept literal applies: `gapDocuments:0`. With no residual site spelling M's names,
   the answer is `complete`.
2. **Name in one region.** M's name appears in one region of one document: `gapDocuments:1`,
   sampled at that place.
3. **Unrelated unresolved site.** An unresolved site elsewhere whose spelling names nothing in
   N(M) is no longer in `unprovenSites`. A control, a residual site that spells M's name,
   stays unproven.
4. **Inert attributes.** A document whose only regions are inert attributes
   (`#[derive(Debug)]`, `#[cfg(test)]`) is not a gap for any target.
5. **Option V, if accepted.** A private field name of M used in a region outside M's subtree
   is not a gap. A control inside the subtree is.

**Negative cases (stay `partial`):**

- **Renames:**
  - #1688's facade pin: `use crate::facade::Renamed` in an opaque region, with the measured
    `pub use crate::provider::Original as Renamed`.
  - The same, with the alias hidden in a `cfg_if!` in the facade.
  - A five-hop alias chain in occurrence mode (beyond `references:v2`'s four edges).
  - `extern crate x as y`.
  - A crate renamed by a dependency key.
  - A metavariable alias (`Original as $n`), which makes N(M) open.
- **Globs:** a hidden `use crate::facade::*;` over a glob re-export of M, and a hidden
  `use super::*;`.
- **Modules:** a `#[path]` module named differently from its file, with the `mod` item hidden
  in a `cfg_if!`.
- **Macro-generated items in M:** a `paste!` item; an item-position user macro whose body
  (defined in another file) declares the referenced name; an unknown derive generating
  `FooBuilder`.
- **Macro forwarding:**
  - `relay! { Original }` into `$crate::provider::$f`.
  - A user macro whose body spells `crate::provider::Original`, invoked with no arguments,
    with its definition **outside S**. The gap is at the invocation.
- **Name-free shapes:** a keyword-only path (`pub(in super::super)` in a token tree); `Self`
  in an impl of M's type; a tuple field `.0` of M's tuple struct.
- **Attribute literals:** `#[serde(with = "crate::codec")]` with M = `codec.rs`.
- **The #1762 counterexamples, adapted** so that the hidden code is a reference to M (say
  `crate::provider::Original`) instead of a call:
  - `r#r` before an escaped literal;
  - a shadowing `format!` that consumes a named argument;
  - `include!("target.inc")`;
  - `${concat(…)}` and `concat_idents!`;
  - the brace-form `include! { "piece.rs" }`, plus an `include!` of a file of M itself (a
    reach site);
  - `use pass as json;`;
  - the symlink `link/../piece.rs`;
  - a forwarded filename with a space;
  - `relay! { 1 }`;
  - `helper::json!` and `helper::params!`;
  - `mod serde_json`, `use helper as serde_json` and `mod std` rebinding;
  - an alias in the includer with `json!` in the included file;
  - the mixed-root `use {core::mem, helper::json};`;
  - an unfinished `use` past the 4 KiB window;
  - a five-edge cached include chain;
  - more than 64 distinct missing include targets;
  - `{LIMIT}` with a continuation before, and inside, the placeholder (the sample anchors at
    the brace).
- **Bounds:** an alias budget that runs out gives #1688's whole-gap answer, with the `note`'s
  reason, and no failure. A held deadline gives `deadline_exceeded`.

Every #1762 fixture already in `completeness_tests` keeps its current result. #1788's
regression fixtures run through the reference probe too.

## 11. Contract

The amendment would be
`docs/amendments/mcp-readonly-pilot-contract/1789-target-scoped-reference-completeness.md`.
Its pointers go at #1688's [The relation and its sites](../amendments/mcp-readonly-pilot-contract/1688-reference-completeness.md#the-relation-and-its-sites)
and [Searched documents and gaps](../amendments/mcp-readonly-pilot-contract/1688-reference-completeness.md#searched-documents-and-gaps),
at #1674's [Probes](../amendments/mcp-readonly-pilot-contract/1674-answer-completeness.md#probes),
and at #1684's [Reference coverage](../amendments/mcp-readonly-pilot-contract/1684-producer-references-in-native-gaps.md#reference-coverage)
(only if question 5 is answered yes). Draft text:

> **Inbound gaps name the target.** For Explore `in` and observed `users`, a searched Rust
> document whose source text was read is a gap document only when its uncovered text could
> hold a site that reaches M. That text is its `opaqueMacros` regions, or the whole text for
> any other cause. A site could reach M when the text holds a name of M, a glob, a path of
> keywords only, `Self` in an impl or trait of M, or (where a producer covers the document) a
> tuple-field access of M's tuple type. Literals, comments and macros are read under #1738's
> rules, as amended by #1788.
>
> **The names of M** are its declarations that another file can name, its module, crate and
> macro names, the identifiers in its own uncovered text, and every alias of any of them, with
> no edge limit. When those names can't be bounded (identifier-building macros, a derive or
> attribute macro that declares unspelled items, or a spent budget), the answer counts every
> uncovered region and every residual site, as before, and the note says why.
>
> **Path and occurrence modes.** Where no selected producer covers a document, a name counts
> only where a native site could hold it: next to `::`, in a `use` or `extern crate`, or inside
> a user macro, a non-inert attribute or a macro definition. Elsewhere it counts anywhere.
>
> **Unproven sites name the target.** A residual, unresolved or unproved site in S whose
> spelling at the answer's pin passes the same test is unproven. One that does not is not in
> the relation. Stale, historical and pending sites keep the #1688 rule.
>
> **Unchanged:** outbound answers, non-Rust documents, unread sources, cause codes, the summary
> shape and `toolVersion`.

**Ratification.** The probe parts (sections 1, 2, 3 and 5) stay in the sound-probe direction
that #1674, #1684 and #1738 set. They can be ratified by the supervisor under the owner's
amendment-ratification delegation (2026-11-08). Three parts go to the owner, because they
change what was ruled or what `complete` rests on: section 4, which narrows #1688's
owner-reviewed inbound candidates; option V; and question 3.

## 12. Questions for the owner and supervisor

1. **Section 4: scope the unproven candidates by the same name proof?** Recommended: yes.
   Without it, no inbound Rust answer can be `complete`.
2. **Option V: visibility narrowing, on the "checkout compiles" assumption of #1210 and
   #1223?** Recommended: yes, as a second slice after the base probe is measured. It moves
   occurrence mode from about 60% of documents to a median of about 19 on this repository.
3. **The macro limit.** Sites that a proc macro, or a macro from outside the checkout,
   hard-codes into the calling crate with no spelling anywhere in the checkout: are they
   covered by `rustNames` ("macros … remain uncertain")? Or does references need a `procMacros`
   limit code (a closed-set addition, so a catalog change and a `toolVersion` bump)?
   Recommended: covered by `rustNames`, and the amendment says so.
4. **Order.** Recommended: #1788 first. This change consumes #1788's literal classification,
   and the 38-document floor stays until #1788 lands.
5. **#1684's call-list `referenceCoverage`:** apply the attribute-literal and alias-closure
   refinements in the same change? Recommended: yes. They only add gaps.
