# Design note: a `textual` completeness status with in-gap candidates (#1795)

**Status:** Proposed, for design review before any code (owner rule, 2026-12-19: soundness
work gets a reviewed design note first). It adds a public status value, so it needs **owner
ratification**. The proposed amendment text is in [section 6](#6-contract); it is written into
`docs/amendments/` with the build. [Section 9](#9-owner-questions) lists what needs a ruling.

**Composes with:**

- **#1790** (PR #1796, being built): the A′ marker `list:{scope?, status, gapDocuments}` on a
  list's first row. `textual` is one more `status` value, and the marker's byte proof is
  unchanged ([section 3.4](#34-the-a-marker-and-the-fitters)).
- **#1788** (design on PR #1792, build on PR #1799): literal-inert local macros. Its proofs
  remove gap documents, which promotes `textual` to `complete`
  ([section 2](#2-relation-to-complete)).
- **#1789** (design on PR #1791): the target's name set N(M) and its alias inventory.
  References need it before they can report `textual` ([section 4](#4-references)). R1 is
  not needed.
- **#1793** (PR #1797): Rust reference-gap credit is withdrawn. Nothing here depends on it.

## Summary of decisions

1. **`textual` means "complete as far as source text can show".** Every site Trellis can
   bind is listed. Every place where unmeasured source spells the target's name is either
   listed as an `unverified` candidate or makes the answer `partial`. What Trellis cannot see
   at all, a text search cannot see either, and the answer names it.
2. **Order: `complete` > `textual` > `partial`.** `complete` is unchanged and stays the proved
   state. `textual` uses the same limits as `complete`, so a `complete` answer always meets
   it ([section 2](#2-relation-to-complete)).
3. **Only incoming calls in 0.3:** `trellis_incoming_calls` and Explore's `callers` sections.
   Outgoing calls, call graphs and every references answer keep `complete` or `partial`.
4. **The name set for calls is the declared name.** Resolved aliases stay the `aliases`
   limit, as they are for `complete`. An `as` rename written inside a gap spells the name, so
   it is caught as `alias` ([section 1.3](#13-the-name-set)).
5. **Every gap document gets one cause** from a closed list. `name`, `alias`, `include` and
   `unread` keep the answer `partial`. `literal`, `included`, `generated` and `macroText`
   don't ([section 1.5](#15-what-each-gap-document-holds)).
6. **A literal in a user macro that spells the name is a candidate, not a blocker.** A text
   search would match it, so it is listed. A literal that doesn't spell the name is
   `macroText`, which isn't promised.
7. **A code spelling in a gap keeps `partial`,** and is still listed as a candidate. This is
   the issue's rule. The alternative is [owner question 2](#9-owner-questions).
8. **References stay `partial` until #1789's fallback probe is built.** That probe gives the
   per-target name test (sections 1–3 of #1789), and `textual` for references then needs no R1
   ([section 4](#4-references)).
9. **A companion precision fix to #1738's `include!` lookup:** a path that starts with `..`
   is followed when it leaves a captured directory. That is sound for `complete` too, and the
   estimate on this repository depends on it ([section 2.2](#22-companion-leading--in-an-include-path)).
10. **`toolVersion` is provisionally 75,** after #1790's 74. The supervisor assigns the batch
    value.

## Problem

In the 2026-12-19 agent benchmark (72 trials, 12 questions, two Trellis arms), agents spent
about 2.2M tokens on grep, read and shell after `partial` calls and references answers. They
also spent about 0.3M re-asking Trellis. The follow-up analysis found:

- **Grep found nothing Trellis lacked.** 0 of 71 target-name greps after `partial` found an
  answer item that no Trellis result returned. 21 found items the agent hadn't fetched yet
  (unfetched pages, projections that dropped rows). The rest found already-returned items and
  noise.
- **Nobody opened a sampled gap.** No agent read the sampled gap location.
- **The gap documents rarely spelled the target.** For the six single-target calls answers,
  27 gap documents each, the target was spelled inside a gap region in 0 documents for five
  targets, and in 1 for the sixth. For the two references answers with 693 gap documents, no
  document spelled the target in gap code.
- **Nothing was reachable only through a gap.** 0 of 231 answer-key items were reachable only
  through a gap region.
- **A grep-only arm didn't need more than a text search.** It found all 231 items, and under 7%
  of its tokens went to macro-related work. All of that work excluded macro arguments; none
  expanded them.

#1674's name probe already knows whether a gap could spell the target. The answer reports
only "N documents could hold a site". For calls, #1738's rule that a string literal in a user
macro "could hold any name" puts a fixed set of documents into every answer, whatever the
target. On this repository that is about 26 documents. The answer is `partial` for a reason
that has nothing to do with the question asked, and agents re-derive it by grep.

## 1. Semantics

### 1.1 The promise

A `textual` incoming-calls answer promises:

> A token-level search for the target's name over the searched documents' captured text,
> outside comments and plain string literals, finds no occurrence that is not either in
> measured source or listed in `gapCandidates`.

Measured source is already handled by the relation's model. Each name-matched call there is
a listed row, or it is left out and counted (`boundElsewhereOmitted`,
`pointsElsewhereOmitted`, which `includeElsewhere:true` lists). A non-call mention is not a
site, under the existing `limits`. So with no `partial` cause, an agent that greps the name
over the same documents learns nothing beyond the rows and the candidates.

**Terms.**

- The **searched documents** are those #1674 already probes: the searched scope, with
  Explore's source filter.
- **Plain string literals** are the literals #1738 and #1788 blank. They are literals in
  proved list macros and literal-inert local macros, in attributes, in `macro_rules!` bodies
  and in `matches!` patterns, and lone format strings. A literal that #1738 keeps as code (one
  in a user macro, or in a poisoned document) is not plain. It is searched, and a match inside
  it is a `literal` candidate ([1.4](#14-what-spells-means)).

### 1.2 Where it applies

| Answer | Status values |
|---|---|
| `trellis_incoming_calls` | `complete`, `textual`, `partial` |
| Explore `callers` of a declaration (`meta.native.incoming.completeness`) | `complete`, `textual`, `partial` |
| `trellis_outgoing_calls`, Explore `callees` | `complete`, `partial`. There is no name to test (`Probe::CallWithin`). |
| `trellis_call_graph`, both directions | `complete`, `partial`. Each hop has its own name, and the benchmark's caller graph really did spell node names in 14 gap documents. A per-hop textual test is a later step. |
| `trellis_references`, Explore `references` and observed users | `complete`, `partial` until [section 4](#4-references)'s follow-up |
| Find, declarations, `referenceCoverage` (#1684) | unchanged |

### 1.3 The name set

For incoming calls, N is the **declared name** that #1674's `Probe::Name` already uses, with
#1674's other-spelling rules:

- a non-ASCII byte, for a non-ASCII name;
- the Kelvin sign, for a Rust name with a `K`;
- a backslash, in Java, JavaScript and TypeScript;
- any non-ASCII byte, in Python.

A qualified call (`store::open_store()`, `Self::open_store()`, `x.open_store()`) spells its
last segment, so **module path segments add nothing** for calls. They matter for references,
where #1789's N(M) holds module, crate and macro names.

**Resolved aliases are not added in 0.3.** The issue proposes "the target's name or a resolved
alias of it". Here is why that isn't proposed for calls:

- **It would make `textual` demand more than `complete`.** Incoming calls don't list a call
  through a rename (`use store::open_store as open; open()`) in measured code. That is the
  `aliases` limit, and a `complete` answer carries it too. Probing gaps for `open` while
  measured `open()` calls stay unlisted would make `textual` stricter than `complete` about
  renames. The order in [section 2](#2-relation-to-complete) would then fail.
- **A rename written in a gap is already caught.** `relay! { use crate::store::open_store as
  open; }` spells `open_store` in gap code, so the document is `alias` (partial), with a
  candidate at the rename.
- **The benchmark had no rename of any target.**
- **Where a checkout-wide alias inventory belongs.** It is #1789's Pass A. Calls can adopt it
  when the `aliases` limit is lifted, and that is a relation change, not a status change
  ([owner question 4](#9-owner-questions)).

### 1.4 What "spells" means

The probe is #1674's and #1738's, unchanged: the identifier-boundary match of N in each opaque
Rust region's calls mask, and in the whole text of a whole-document gap. `textual` adds only a
**classification** of what the match is:

- **Comments** never match (#1738 blanks them).
- **Plain string literals** never match. They are blanked as before.
- **Code.** A match outside every literal is a `name` or `alias` occurrence (1.5). Code
  includes:
  - an identifier passed to a user macro (`relay! { open_store }`);
  - a `name = value` format argument's name;
  - the text after an uncertain token boundary, which #1738 keeps as code.
- **A literal kept as code.** A match inside one is a `literal` occurrence. Both the raw text
  and, when the literal has escapes, its decoded value are matched. A decoded match is listed
  even though grep would miss it. That errs toward listing.
- **Whole-document gaps** (parser recovery, walk bounds, a kept file module, a failed tuple,
  and every non-Rust document) have no masks. Any match there, comments included, is `name`,
  as #1674 already counts it.

**Literals in user-macro arguments: candidates, not exclusions.** #1738 says a string literal
in a user macro "could hold any name". It means the macro could forward the literal to
`include!` or build an identifier from it. For `textual` this splits:

- **The literal spells N** (`relay!("open_store")`). A text search matches it, so it is
  listed as a `literal` candidate. It doesn't block `textual`: a literal becomes a call only
  by being built into an identifier or by naming a file, and neither is a spelling a name
  search can see. Leaving it out would let grep find something the answer never mentioned.
- **The literal doesn't spell N** (`selected_ensure!(ok, "read failed")`). No text search for
  N can match it. This is `macroText`, which is not promised. The answer counts it.

### 1.5 What each gap document holds

Each gap document gets exactly one cause. When several apply, the first in this order wins.
The counts sum to `gapDocuments`, which keeps #1674's meaning unchanged.

| Cause | The document's unmeasured source holds | Status effect | Candidate row |
|---|---|---|---|
| `unread` | everything: it was admitted without its text (#576: oversized, not UTF-8, not a regular file). A text search can read it. | `partial` | no; sampled in `gaps` |
| `include` | text Trellis did not read, brought in by something it sees (details below) | `partial` | no; sampled in `gaps` |
| `alias` | N in code, as the source of an `as` rename | `partial` | yes |
| `name` | N in code | `partial` | yes |
| `literal` | N only inside literals a user macro keeps | none | yes |
| `included` | an `include!`, or a macro-loaded `mod`, of a **searched** document whose own text spells N. The sites are listed, or probed, under that document. | none | no |
| `generated` | an `include!` whose path is built on `env!("OUT_DIR")`: build output, outside the checkout | none; not promised | no |
| `macroText` | none of the above. It could hold a site only through a literal a user macro keeps that doesn't spell N. That is #1738's "could hold any name", or a poisoned document's literals. | none; not promised | no |

**`include` in detail.** A document is `include` when a gap holds any of these:

- **An `include!` #1738's lookup doesn't follow.** That covers:
  - a computed path other than an `OUT_DIR` one (`concat!(env!("CARGO_MANIFEST_DIR"), …)` is a
    checkout path);
  - a `..` that [2.2](#22-companion-leading--in-an-include-path) doesn't admit;
  - a target outside the checkout or not captured;
  - a spent include budget;
  - a metavariable argument, as in a `macro_rules!` body `include!($s)`.
- **A followed `include!` whose text spells N**, when the included document is not itself
  searched.
- **The word `include` in code,** other than as the name of a built-in `include!` invocation,
  which the lookup above classifies. It catches assembled invocations such as `$a ! $c` with
  `m!(include, ("piece.inc"))` (#1788 N4).
- **A `mod` item in a macro's tokens or transcriber** (#1788 C4). The exception is a plain
  `mod NAME;` (no `#[path]` and no metavariable) whose file, `NAME.rs` or `NAME/mod.rs` in the
  invoking document's module directory, is a captured, searched document. That case is
  `included`.

**So every checkout macro that can include text is seen where it is defined.** A forwarding
`macro_rules! fwd { ($s:literal) => { include!($s) } }` makes its own defining document
`include`, so every answer that searches that document is `partial`. That holds whether the
invocation is local or in another document, and however deep the chain is. What isn't seen is
a forwarder defined outside the searched documents, in a dependency or behind an Explore source
filter. That is the "macros defined outside the searched documents" item in
[1.7](#17-not-promised).

**The cost is one pass.** Today `DocumentRegions::first` returns the earliest place any probe
could match. The classifier walks the same masks and the same include summaries, and keeps,
per document:

- the earliest `name` or `alias` occurrence;
- the earliest `literal` occurrence;
- the strongest include class.

Two scanner records grow:

- `Scan` records the range of each literal it keeps as code, not only the first.
- `Spelled` splits its `any` into `unreadInclude` and `keptLiteral`, and splits its words into
  code words and literal words.

The include walk, its bounds and its deadline checks are unchanged.

### 1.6 The status rule

`complete` is unchanged (#1674, #1700): `truncated` is false, the counts cover the whole
relation, `unprovenSites` is 0 and `gapDocuments` is 0.

Otherwise, `textual` holds exactly when all of these hold:

- `truncated` is false;
- the counts cover the whole relation: the page starts at offset 0, or it is a pinned last page
  (#1700);
- no gap document is `unread`, `include`, `alias` or `name`;
- every `literal` document is listed in `gapCandidates`, which means there are at most 8 of
  them.

Everything else is `partial`.

`unprovenSites` may be above 0 in a `textual` answer:

- **Listed unproven callers** (`pointsHere`, `noTarget`) are rows, each with its label.
  Without a selected producer every caller is unproven, so such an answer could never be
  `complete`. It can now be `textual`, which is what a grep-only agent establishes.
- **Unproven callers left out by #1638** are counted in `pointsElsewhereOmitted`, and the note
  says that `includeElsewhere:true` lists them.

### 1.7 Not promised

A `textual` answer doesn't promise sites that the searched text never spells as the name. A
text search can't find these either:

- **identifiers a macro builds** from other tokens or from literals (`paste!`,
  `concat_idents!`, `${concat(…)}`), and text a macro includes from a string it is given
  (`macroText`);
- **build output** that an `include!` brings in from `OUT_DIR` (`generated`);
- **output of macros defined outside the searched documents**: a dependency's macros,
  procedural macros (`procMacros`), and checkout macros that an Explore source filter leaves
  out;
- **calls through renames and re-exports** (`aliases`, `reExports`), **function values**,
  **dynamic dispatch** and **implicit calls**, the existing `limits`.

The first three are what the gap causes count. The last item is the relation's fixed `limits`,
the same for `complete`.

**A residual risk.** The search is over the searched documents. A file Trellis doesn't capture
can still be reached through a macro defined outside them, for example a dependency macro that
forwards a literal to `include!`. A repository-wide grep could match that file, and this
answer won't have said so. Inside the searched documents, every `include!` and macro-loaded
`mod` is `include` ([1.5](#15-what-each-gap-document-holds)). This is
[owner question 6](#9-owner-questions).

### 1.8 How the issue's partial causes map

| The issue's cause | Here |
|---|---|
| A gap spells the target | `name`, `partial`, with a candidate row |
| A gap spells an alias of the target | An `as` rename in a gap is `alias`. A resolved alias elsewhere is the `aliases` limit (1.3). |
| An alias or glob of the target in a gap | A glob doesn't rename, so calls through it spell the name; for calls it changes nothing. For references, globs and keyword-only paths block ([section 4](#4-references)). |
| An `include!` that couldn't be followed | `include`, `partial`. Build output (`OUT_DIR`) is `generated`, not promised. |
| A proc-macro attribute in scope | **Not a cause.** It is the `procMacros` limit, as for `complete` (section 2). The attribute's own arguments are gap text and are probed. A checkout proc macro that hard-codes the name spells it in its own source, which is probed when it is searched (`quote! { open_store() }` is `name`). |
| Paging, size and deadline bounds | `truncated`, or a page that doesn't cover the whole relation: `partial`, with today's note. A deadline fails with the retryable `deadline_exceeded`, never with an answer. More than 8 `literal` documents: `partial`. |
| Unread documents | `unread`, `partial` |

## 2. Relation to `complete`

**`textual` is strictly weaker than `complete`.** Every `complete` answer meets the `textual`
conditions: it has no gap document, so no cause, and no candidates. `textual` adds no
requirement that `complete` lacks. Every limit of `complete` (`aliases`, `procMacros`, and the
rest) is a limit of `textual`. That is why a proc-macro attribute and a resolved alias are not
`textual` blockers. Making them blockers would let an answer be `complete` while failing
`textual`'s promise.

**`textual` is strictly stronger than `partial`.** A `partial` answer either has a place a text
search could find and Trellis didn't list or can't bound, or it isn't the whole relation.

**The status is computed in order:** `complete` first, then `textual`, then `partial`.

### 2.1 #1788 promotes `textual` to `complete`

#1788 removes gap documents, and doesn't add `textual` blockers, except through its C4:

- **A (literal-inert local macros) and B (qualified ecosystem macros)** blank literals that
  #1738 keeps today. A `macroText` document whose only kept literals become plain stops being a
  gap document. A `literal` document whose matching literal becomes plain stops being a
  candidate.
- **C3 (binding-open documents)** poisons a document's macro identity. Its literals stay kept,
  so they are `macroText` or `literal`, and the answer is still `textual`.
- **C4 (macro-loaded modules)** makes a region hold any name. Here such a region is `include`,
  unless its module file is a captured, searched document (`included`).

When the last `macroText`, `literal`, `included` and `generated` documents are gone, and the
answer has no unproven site, `gapDocuments` is 0 and the answer is `complete`. That needs
#1788's D (cross-document macros) or R1-based call credit on this repository, because nine
documents use `selected_ensure!` from another document. **Until then, those nine are
`macroText`, and the answer is `textual`.**

The order is independent: `textual` can be built before or after #1788's PR #1799. Tests that
#1788 adds asserting `partial` from a user-macro literal alone become `textual` tests, as
[section 7.3](#73-rewritten-tests) says.

### 2.2 Companion: leading `..` in an include path

#1738 refuses any `include!` path with a `..` segment, because "a symbolic link may lead
elsewhere than the lexical path". That refusal is broader than it needs to be:

- Capture never walks a symlink and never admits one as a source (`src/capture.rs`). So the
  directory of a captured document is a real directory, reached through real directories.
- A `..` at the **start** of the literal steps out of that directory to its real parent. If the
  remaining segments only descend to a captured document, every step is a real directory or
  file.

**The rule.** For an `include!` whose argument is one plain literal:

- its leading `../` segments are followed, but no further up than the checkout root;
- the rest of the path only descends;
- the joined path must name a captured, read document of the same revision, source set and
  language.

Then it is looked up exactly as a descending path is.

A `..` anywhere else (`link/../piece.rs`) stays a gap. #1762's symlink fixture is that shape,
and keeps its result.

**Why it matters here.** This repository has two test documents that
`include!("../build/….rs")`. Both are in every incoming-calls scope, and both are gaps today.
Without this rule they make every incoming-calls answer here `partial` (`include`), and the
[estimate](#8-expected-effect) would not hold.

**Scope.** The rule is sound for `complete` too, and for every probe that follows includes. It
belongs with #1738's lookup, and the supervisor can ratify it in the sound-probe direction, the
same route #1738 took. It can land on its own, before `textual`
([owner question 7](#9-owner-questions)).

## 3. Candidate rows

### 3.1 Shape

The incoming-calls completeness summary
(`data.completeness`, and Explore's `meta.native.incoming.completeness`) becomes:

```
completeness:{status:"complete"|"textual"|"partial", truncated:boolean, boundSites:UInt,
  unprovenSites:UInt, gapDocuments:UInt,
  gaps:[{path:Path,line:UInt,cause:"unread"|"include"}] (at most 3),
  causes:[{cause:Cause,count:UInt}],
  gapCandidates:[{path:Path,line:UInt,cause:"name"|"alias"|"literal",
    region:"macro"|"attribute"|"macroRules"|"format"|"include"|"document",
    unverified:true}] (at most 8),
  limits:[code], note:Text}
```

**`causes`** counts the gap documents by cause, most documents first, then by code. It is empty
when `gapDocuments` is 0.

**`gaps`** now samples only the blocking documents that have no candidate row: `unread` and
`include`, the first 3 in path order. It is empty on a `textual` or `complete` answer.

- The benchmark's sampled gap was a `macroText` floor document, and no agent opened it. A
  sample of one now always names a place that keeps the answer `partial`.
- This drops #1674's rule that `gaps` samples the first gap documents of any kind. That rule
  isn't a correctness or stability rule, so its tests are rewritten.

**`gapCandidates`** has one row per `name`, `alias` or `literal` document: its first such
occurrence, in path order, at most 8.

- `line` is the occurrence's line, counted from the document's leading bytes as #1674's samples
  are.
- `region` comes from the gap's leading tokens:
  - `#` is `attribute`;
  - `macro_rules` is `macroRules`;
  - a lone string literal, or a format argument name, is `format`;
  - anything else is `macro`;
  - a whole-document gap is `document`;
  - a spelling reached through a followed `include!` is `include`, reported at the
    `include!`.
- **`unverified` is the constant `true`.** A candidate is not a site, and Trellis hasn't bound
  it. The flag travels with the row, so an agent that merges candidates into its own list of
  rows still sees it.

**Candidates never go in a row array** (`callers`, Explore `rows`). The benchmark's agents
projected rows to `path:line` pairs and counted them. A candidate there would become a caller
in the agent's answer, which is an accuracy loss rather than a token saving.

### 3.2 Bounds

- **Candidates: at most 8 rows.** `causes` gives their exact document counts.
  - A `textual` answer needs every `literal` document listed, so 9 or more of them make it
    `partial`.
  - A `partial` answer lists the first 8 of any kind.
  - The benchmark's answers would have had 0 candidates, or 1 for one target.
- **No paging of candidates.** Like `gapDocuments` and `gaps`, the summary covers the whole
  searched scope, and it is the same on every page of one basis (#1700). Paging the rows
  doesn't page the candidates.
- **Work.** Line numbers mean at most 11 prefix reads per answer, up from 3: 8 candidates and 3
  samples, each the document's bytes up to the place. Everything else is the existing probe's
  single pass, under the existing deadline checks ([1.5](#15-what-each-gap-document-holds)).

### 3.3 Bytes

Measured as compact JSON on representative values (a 30-byte path, four-digit counts), after
#1790 drops the note's fixed sentence:

| Summary | Bytes |
|---|---:|
| Today's `partial` floor answer: 3 `gaps` samples, the #1790 note | about 433 |
| The same answer as `textual`: `gaps:[]`, two `causes`, `gapCandidates:[]`, the [new note](#5-wording) | about 435 |
| `partial` with one `name` candidate | about 582 |
| One candidate row | about 100, plus its path |
| `causes` at its worst: 8 codes, 16-digit counts | about 370 |

So a `textual` answer costs what today's `partial` answer costs. Candidates add about 100
bytes plus the path for each, at most 8 rows.

### 3.4 The A′ marker and the fitters

- **The marker.** #1790's marker repeats `status` and `gapDocuments` from this summary:
  `list:{scope:"nativeCalls", status:"textual", gapDocuments:n}`. `"textual"` is as long as
  `"partial"`, so the marker's maximum (82 bytes for callers) and #1790's per-header bound
  (at least 35 bytes saved for callers) are unchanged.
- **Nothing else goes in the marker.** A candidate count would break that bound. A `textual`
  answer's candidates are only `literal`s, and the likely sites (`name`, `alias`) already make
  the marker say `partial`.
- **The fitters.** They charge the summary as they do today:
  - the call-list fit reserves `data.completeness` before choosing rows (65,536-byte frame);
  - Explore's section fit charges the `meta.native.incoming` header under the 24,576-byte page
    target and the 49,152-byte full-detail frame.

  The caps don't change. A page with candidates may fit fewer rows; one without them fits as
  many as today. The lone-row rules are unchanged.

## 4. References

**Decision: references keep `complete` and `partial` in 0.3.** `textual` for references waits
for #1789's fallback probe, its sections 1–3. It doesn't need R1.

**Why a per-target name test is required, and #1674's one-name probe isn't enough.**

- **#1688 deliberately uses no name test** (owner ruling, 2026-12-17). Prime's condition for any
  name shortcut was that its spellings provably cover the resolver.
- **A file target has many names,** not one: every nameable declaration, its module and crate
  names, and every alias of each, from a checkout-wide inventory.
- **Some sites spell no name:** globs, keyword-only paths, `Self` and reach sites.
- #1789's N(M), its alias inventory, its macro chain summaries and its name-free shapes are
  exactly that test. Nothing smaller is sound.

**Why R1 isn't needed.** R1 settles gaps, which only `complete` needs. `textual` runs the same
fallback probe and classifies what it finds. A producer-settled gap simply isn't a gap.

**What `textual` for references would be.** It ships in the build that lands #1789's fallback
probe, or right after it, with its own amendment and version.

- **Classes.** These follow 1.5, read with #1789 section 3's table:
  - a name in N(M) in gap code is `name` (`alias` for a hidden `as`);
  - a glob, a keyword-only path, `Self` under #1789's rule, or a tuple field is a new
    blocking `nameFree`;
  - an unproved include is `include`;
  - an `OUT_DIR` include is `generated`;
  - kept literals are `literal` or `macroText`;
  - an untrusted macro chain whose definitions are checkout text is probed where it is
    written.
- **When N(M) is open.** #1789 opens N(M), and falls back to #1688, for every incomplete
  input. For `textual`, only inputs a text search could read open it:
  - an unread document;
  - an `include!` of a checkout path that wasn't followed.

  Inputs that no text search could read anyway don't open it for `textual`, and are not
  promised:
  - `OUT_DIR` output;
  - checkout proc-macro crates;
  - untrusted macro chains.

  On this repository, #1789 found N(M) open only because of the fixture packages' `OUT_DIR`
  include and proc-macro crates. So `textual` for references is reachable here, where `complete`
  isn't.
- **Unproven sites.** #1688 counts every residual site in S and lists none, about 868 under
  `src/` here. For `textual`:
  - a residual site whose recorded witness doesn't spell N(M) can't reach M by any spelling a
    text search sees, so it doesn't block;
  - one whose witness does spell N(M) blocks (`unresolved`), with a candidate row.

  This is #1789 section 4's witness test, applied to `textual` only. #1789 asks the owner
  whether to apply it to `complete` (its question 1). Applying it to the weaker status is part
  of this note's ratification ([owner question 5](#9-owner-questions)).
- **Cross-language irrelevance.** Worth checking alongside: the benchmark's JavaScript-file
  target got 693 Rust gap documents. If no Rust `references:v2` site, reach sites included, can
  resolve to a non-Rust document, a Rust gap can't hide a reference to a JavaScript file.
  Those answers would then drop their Rust gaps without any name test. That is #1789's or
  #1688's rule to make, not this note's.
- **Outbound answers** (`trellis_references`, Explore `out`) have no target to name. They never
  report `textual`.

**Shapes in 0.3.**

- `ReferenceCompleteness` is unchanged.
- #1790's shared `ListStatus` gains `textual`, because the call markers need it. A reference
  marker never carries it until the reference summary can. The catalog descriptions say so.
- References acceptance ("References answers apply the same per-target test") is met by the
  follow-up. Until then, a test asserts that no references answer reports `textual`.

## 5. Wording

The analysis found that agents ignored the long note. The note said "could hold a site", which
said nothing about whether the name was there, though Trellis already knew it wasn't. The
decisive token is the status, and #1790 puts it where projections keep it. The note's job is
to say plainly what a text search would and wouldn't add. It stays short.

**The note**, after #1790 drops the fixed limits sentence. The clauses come in this order;
those that don't apply are left out.

| Clause | When | Text (example) |
|---|---|---|
| Cut | `truncated`, or a page that doesn't cover the relation | today's #1700 text, unchanged |
| Unproven | `unprovenSites` > 0 | today's text, plus "N more name matches left out as pointing elsewhere; `includeElsewhere:true` lists them" when #1638 omitted unproven callers |
| Status | `textual`, no candidates | "No unmeasured code spells `open_store`: a text search finds no more sites." |
| | `textual`, `literal` candidates | "`open_store` appears in unmeasured source only inside 2 macro strings (gapCandidates): a text search finds no more sites." |
| | `partial`, candidates | "Unmeasured code spells `open_store` in 2 documents that Trellis could not measure (gapCandidates)." |
| | `partial`, `include` or `unread` | "1 `include!` brings in text Trellis did not read (see gaps)." / "1 searched document was not read (see gaps)." |
| | `complete` | today's text |
| Unseen | `macroText` or `generated` > 0 | "Neither can see names that macros in 26 documents could build, or build output from 1 `include!`." |

Every number and name in a clause comes from the summary. A typical `textual` note is about 130
bytes, for example:

> No unmeasured code spells `open_store`: a text search finds no more sites. Neither can see
> names that macros in 26 documents could build.

**`limits`** are unchanged and fixed per relation: `aliases`, `functionValues`, `reExports`,
`dynamicDispatch`, `implicitCalls` and `procMacros`. The two things a `textual` answer adds to
what isn't promised, `macroText` and `generated`, are `causes` codes with counts. So no new
limit code is needed, and `limits` stays the same on every answer of the relation.

**Labels.**

- **`coverageIncomplete`** is still present exactly when `gapDocuments > 0` (#1674). Its
  message follows the status:
  - `textual`: "Unmeasured source in 26 searched documents; none spells `open_store` in code."
  - `partial`: today's form, at the first blocking place: "… could hold a site of this answer;
    first at `path:line` (`cause`)".
- **The envelope's and the section's `partial` stays `true` on a `textual` answer.**
  - The rule becomes `status != "complete"`, where #1674 had `status == "partial"`.
  - `partial` is the shared proof label, and the catalog says "`partial:true` is no proof of
    absence". A `textual` answer is no proof of absence either.
  - The distinction lives in `status`, the marker and the note.
  - [Owner question 3](#9-owner-questions) is the alternative.

## 6. Contract

### 6.1 Proposed amendment

File: `docs/amendments/mcp-readonly-pilot-contract/1795-textual-completeness.md`.

> # Amendment (#1795): a `textual` status for incoming calls
>
> - **Issue:** [#1795](https://github.com/SquashMerge/trellis/issues/1795)
> - **Owner ruling:** *(to record)* the owner ratifies `textual` as a public completeness status,
>   with the answers to the design note's owner questions
> - **Date:** *(the ruling's date)*
> - **Ratification:** proposed, for owner ratification: it adds a status value and changes the
>   `partial` label rule
> - **Amends:** [#1674 the summary](1674-answer-completeness.md#the-summary),
>   [#1674 labels](1674-answer-completeness.md#labels),
>   [#1700 completeness of a page](1700-call-list-paging.md#completeness-of-a-page),
>   [#1738 opaque Rust regions](1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region),
>   #1790's marker *(its file, once merged)*
>
> `toolVersion` is **75** (previously 74, #1790), the merge batch's value.
>
> **The status.** The completeness of `trellis_incoming_calls`, and of Explore's declaration
> `callers` sections, adds `textual` between `complete` and `partial`. It means: every
> name-matched site in measured source is listed, or counted as left out with a way to list it,
> and a token search for the declaration's name over the searched documents, outside comments
> and the literals #1738 and #1788 skip, finds no occurrence in unmeasured source that isn't
> listed in `gapCandidates`. Other answers keep `complete` and `partial`.
>
> **Causes.** Each gap document has one cause, the first of these that applies:
>
> 1. `unread`: admitted without its text;
> 2. `include`: an `include!` the lookup doesn't follow, other than an `OUT_DIR` path; a
>    followed one whose text spells the name and isn't a searched document; the word `include`
>    in code, other than naming a built-in `include!` invocation; or a `mod` item in a macro
>    whose file isn't a captured, searched document;
> 3. `alias`: the name in code, before `as`;
> 4. `name`: the name in code;
> 5. `literal`: the name only inside literals a user macro keeps;
> 6. `included`: an `include!` or macro-loaded `mod` of a searched document whose own text
>    spells the name;
> 7. `generated`: an `include!` built on `env!("OUT_DIR")`;
> 8. `macroText`: anything else.
>
> `causes` counts them; the counts sum to `gapDocuments`.
>
> **Status rule.** `complete` is unchanged. Otherwise the answer is `textual` when it is not
> truncated, it covers the whole relation (#1700), no document is `unread`, `include`, `alias`
> or `name`, and every `literal` document is listed. Otherwise it is `partial`. `textual` has
> the same `limits` as `complete`.
>
> **Summary.**
> - `gaps` samples at most 3 `unread` or `include` documents, each with its `cause`.
> - `gapCandidates` lists at most 8 `name`, `alias` or `literal` documents, in path order, each
>   at its first such occurrence: `{path, line, cause, region, unverified:true}`.
> - `causes` is `[{cause, count}]`, most documents first.
> - The note says whether a text search would find more, and counts what neither can see.
>
> **Labels.** The envelope's and the section's `partial` is `status != "complete"`.
> `coverageIncomplete` keeps its rule; on a `textual` answer its message says no gap spells the
> name.
>
> **Marker.** #1790's `list.status` may be `textual`, equal to the summary's.
>
> **Include paths.** An `include!` literal's leading `../` segments are followed, no higher than
> the checkout root, when the rest only descends to a captured, read document of the same
> revision, source set and language. A captured document's directory is a real directory, so
> its parent is too. Any other `..` is a gap, as before.
>
> **Unchanged:** outgoing calls, call graphs, every references answer (`ReferenceCompleteness`),
> `referenceCoverage`, the probes' matching rules, `limits`, bounds and caps.

### 6.2 Pointers

Each pointer is one line, placed right after the rule it changes:

- **#1674 [The summary](../amendments/mcp-readonly-pilot-contract/1674-answer-completeness.md#the-summary):**
  after the `status` bullet.
- **#1674 [Labels](../amendments/mcp-readonly-pilot-contract/1674-answer-completeness.md#labels):**
  after the "Incoming and outgoing calls" bullet.
- **#1700 [Completeness of a page](../amendments/mcp-readonly-pilot-contract/1700-call-list-paging.md#completeness-of-a-page):**
  after the `status` bullet.
- **#1738 [What a probe reads](../amendments/mcp-readonly-pilot-contract/1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region):**
  after the `include!` bullet's "For names and references" sub-bullet. This is for the
  include-path rule. If that rule lands first as its own change (owner question 7), it carries
  its own amendment, and this one drops the part.
- **#1790's marker:** in `1790-list-status-on-first-row.md` "The marker", after its "Values"
  bullet, once #1790 has merged.
- **#1688:** none in 0.3. The references follow-up adds its own.

`python3 tools/amendments.py` checks the header, the back-links and the links when the file is
added.

### 6.3 Catalog and budgets

| Budget | Effect |
|---|---|
| Tool descriptions and default advertised envelopes | unchanged, so code-mode discovery is unchanged: `DISCOVERY_BYTES`, `EXPLORE_DISCOVERY_BYTES` and #1744's pins |
| Advertised Explore entry (≤ 3,072, ≤ 4,096 per #1744) | 0 |
| **Full Explore entry (≤ 12,288)** | **0, staying at 11,335.** Explore's full schema leaves native call rows and section `meta` open, and A′ keeps it there (#1790 §4.3). `textual` adds nothing to it. |
| `trellis_incoming_calls` full output schema | about +1,000 bytes: `textual` in `status`; closed `causes` and `gapCandidates`, with their enums and one-line descriptions; `cause` on `gaps` items. Outgoing calls and call graphs keep their own `Completeness` unchanged. |
| #1790's `ListStatus`, in the call lists' and `trellis_references`' schemas | +10 bytes each: `"textual"` in its `status` enum |
| Full `all` catalog | about +1,030, on top of #1790's +280, against 267,173 today: far under #1725's 507,904-byte headroom line |

**`toolVersion`:** provisionally **75**, one past #1790's 74. The supervisor assigns the merge
batch's value. The catalog fixtures are re-blessed.

### 6.4 Ratification

- **Owner:** `textual`, a new public status value and a change to the `partial` label rule,
  together with the questions in section 9.
- **Supervisor:** the include-path rule of [2.2](#22-companion-leading--in-an-include-path), if it
  lands on its own. It is a #1738 precision fix in the sound-probe direction, and it is needed
  for `complete` too.

## 7. Tests

Unit tests go in `src/store/unmeasured.rs` (`unmeasured::tests`): classification, masks and
the include lookup. Published-fixture tests go in `src/mcp/projection/completeness_tests.rs`.

Each fixture asserts:

- `status`, `gapDocuments` and `causes`;
- `gaps` and `gapCandidates`, with path, line, cause and region;
- the note's status clause;
- the marker.

It does so for `trellis_incoming_calls`, and for an Explore `callers` section where the case
says so. Every Rust program in a negative case is one that stable rustc accepts.

### 7.1 Positive: `textual`

- **P1. The floor.** A cross-document user macro is invoked with a literal that doesn't spell
  the target (the `selected_ensure!` shape), and the target is called in measured code.
  - Result: `textual`, `causes:[{cause:"macroText",count:1}]`, `gaps:[]`, `gapCandidates:[]`. The note has
    the "no more sites" clause and the "macros in 1 document" clause.
  - The marker is `{scope:"nativeCalls", status:"textual", gapDocuments:1}`.
  - The same in an Explore `callers` section, in both detail modes.
- **P2. A literal candidate.** `relay!("open_store")` with `relay!` a user macro: `textual`,
  with one `literal` candidate at the invocation's line, region `macro`. A decoded-escape
  variant (`"\x6fpen_store"`) gives the same candidate.
- **P3. Build output.** `include!(concat!(env!("OUT_DIR"), "/generated.rs"))`: `textual`,
  `generated:1`.
- **P4. No producer.** Every caller is listed `noTarget`, with no gap: `textual`, with
  `unprovenSites` equal to the row count. Not `complete`.
- **P5. Left out, unproven.** A #1638-omitted caller whose binding is stale: `textual`. The note
  names `pointsElsewhereOmitted` and `includeElsewhere`.
- **P6. Followed includes.**
  - `include!("../build/inputs.rs")` from `src/inputs_tests.rs`, where `build/inputs.rs` is
    captured and searched (2.2):
    - its text doesn't spell the target: the includer isn't a gap document for that include;
    - its text spells it: `included`, `textual`, and the call is listed as a row from
      `build/inputs.rs`.
  - The same shape with `include! { "piece.rs" }` (brace form).
- **P7. A macro-loaded module that is captured.** `items! { mod inner; }` with `inner.rs`
  captured and searched (#1788 C4): `included`, `textual`.
- **P8. A pinned last page.** A pinned last page of a `textual` relation is `textual`. Page 2
  without `expectedBasis` is `partial`, with #1700's note.
- **P9. Exactly 8 `literal` documents** give `textual`, with 8 candidates.
- **P10. Not promised: built identifiers.** Each of these is `textual`, with `macroText` and the
  note's "macros could build" clause:
  - `concat_idents!(open_, store)()` (#1762's concat case);
  - `${concat(open_, store)}` in a local macro;
  - `paste! { [<open _store>]() }`.

  `gapDocuments` is 1, so the answer is never `complete`. Grep for the name finds none of
  them.

### 7.2 Negative: `partial`

Each case asserts `partial`, the cause, and the candidate or gap at the stated place.

- **N1. Identifier in a user macro.** `relay! { open_store }`: `name`, with a candidate at the
  invocation, region `macro`. This is #1762's `user_macros_could_hold_a_site_whatever_their_arguments`.
- **N2. The name in a macro body.** `relay! { 1 }` with
  `macro_rules! relay { ($x:literal) => { open_store() + $x } }` in a searched document:
  `name`, with a candidate at the definition's line, region `macroRules`.
- **N3. A real call inside macro arguments.** `expired!("source", store.open_store(…))`, the
  benchmark's single in-gap spelling in a test macro: `name`, with one candidate.
- **N4. Unfollowed includes.** Each gives `include`, sampled in `gaps`:
  - `include!("target.inc")` with an uncaptured `.inc`;
  - the symlinked `link/../piece.rs` (a `..` that isn't leading);
  - a five-edge chain past the depth bound;
  - more than 64 missing targets;
  - `include!(concat!(env!("CARGO_MANIFEST_DIR"), "/x.rs"))`.
- **N5. Forwarders, seen at their definition.** A forwarder's definition is in a searched
  document, and the invocation's literal doesn't spell the target. Each case gives `include` at
  the definition's `include!($s)`:
  - #1788 N1: `outer!("piece.inc")` → `inner!` → `include!($s)`, local, and a three-deep
    chain;
  - #1788 N2: `$x:tt` forwarded into `include!`;
  - N3's wild run, with `relay!` local, and with it cross-document;
  - #1762's `use pass as json;` with a local forwarding `pass`;
  - #1788 N14 (`#[macro_use] mod fwd`), N15 (qualifier stripping), N17 (`async!` in edition
    2015), N18 and N19 (generated bindings), and N21 (`include!` in item position), each with
    its forwarder searched.
- **N6. Assembled invocations** (#1788 N4): `$a ! $c` with `m!(include, ("piece.inc"))`, and
  the separator-change variant. The word `include` in code gives `include`.
- **N7. Macro-loaded modules not captured.** Each gives `include` (#1788 C4):
  - N20's symlinked `hidden.rs`;
  - `#[path = "code.inc"] mod hidden;` through `items!`;
  - `load!(mod, hidden)` (N22);
  - `($n:ident) => { mod $n; }`.
- **N8. A hidden rename.** `relay! { use crate::store::open_store as open; }`: `alias`, with a
  candidate.
- **N9. A shadowed `format!` that consumes a named argument.**
  `macro_rules! format { … }` with `format!("{}", open_store = 1)`: `name`. The argument name
  is code.
- **N10. Uncertain boundaries.** #1762's `r#r` before an escaped literal, followed by the name:
  `name`.
- **N11. Other spellings.** A Kelvin-sign spelling for a name with `K`, and a non-ASCII byte
  for a non-ASCII name: `name`.
- **N12. Unread.** An oversized searched document: `unread`.
- **N13. Whole-document gap.** A Rust document with parser recovery that spells the name only
  in a comment: `name`, region `document`. This is conservative, since it has no masks.
- **N14. Bounds.**
  - A truncated page (`limit`, and the response bytes) is `partial` with today's note.
  - Nine `literal` documents give `partial`, with 8 candidates and `causes` `literal:9`.
- **N15. Not textual surfaces.** None of these ever reports `textual`, on the same fixtures:
  outgoing calls, Explore `callees`, both call-graph directions, `trellis_references`, Explore
  `references` and observed users.

### 7.3 Rewritten tests

- **The #1762 regressions stay non-`complete`.** Each existing fixture in
  `completeness_tests.rs` keeps its `gapDocuments` and its first place. Those that relied only
  on a kept literal that doesn't spell the target now assert `textual` with `macroText`, not
  `partial`. Today that is the `selected_ensure!`-shaped fixture, `helper::json!` and
  `helper::params!` without a searched forwarder, and the rebinding fixtures (`mod
  serde_json`, `use helper as serde_json`, `mod std`, the mixed-root `use`, the unfinished
  `use` past 4 KiB). Each also gets a twin with the target spelled in the literal (`literal`)
  or in code (`name`).
- **#1788's 7.4 no-credit control.** It asserts that the calls answer isn't `complete`, with
  `gapDocuments` and the gap place unchanged, instead of `status:"partial"`. The cause is
  `include` when its `relay!` forwards to `include!` in a searched definition, and `macroText`
  otherwise.
- **`gaps` samples.** Tests that pinned `gaps` to the first gap documents of any kind are
  rewritten to the new rule (3.1). They pinned a dropped invariant.

### 7.4 Monotonicity

A property-style unit test over the classifier's inputs checks two things:

- `complete` never coincides with a `textual` blocker;
- removing a gap document never moves an answer from `textual` to `partial`.

## 8. Expected effect

The issue estimates about 0.3–0.7M tokens per benchmark run. This design ships calls first,
which changes how that estimate splits.

**What the estimate rests on:**

1. **Agents see the status.** #1790's A′ marker carries it on the first row, where rows-only
   projections keep it. The direct saving below is counted only after answers whose status the
   agent saw.
2. **The floor really is `macroText`.** On the benchmark's six single-target calls answers,
   the analysis reconstructed 25 of the 27 floor documents. Those without an `include!` hold
   user or unlisted macros whose literals don't spell the target, so they are `macroText`
   here. Of the `include!`s in the corpus:
   - one document's are followed, and it is a gap only for names its included files spell;
   - one is build output (`generated`);
   - two use a leading `..`, which needs the [include-path rule](#22-companion-leading--in-an-include-path).

   **Without that rule, every calls answer on that corpus stays `partial`,** and the calls
   saving is 0.
3. **Five of the six targets have no in-gap spelling,** so they become `textual` with no
   candidates. The sixth has one code spelling inside a test macro, so it stays `partial`,
   with one candidate.

**Calls, in 0.3.**

- **Direct:** about **0.2M per run**. That is the verification greps that found nothing new
  after the five flipped answers: 20 calls, about 198k tokens.
- **Upper bound:** about **0.4–0.6M**. That assumes agents stop after `textual` as they
  stopped after `complete`. In the 12-17 run, the follow-up after `complete` answers was 22
  calls and about 0.21M. The follow-up in the windows of the five answers was about 0.58M, but
  part of it found rows the agent hadn't fetched yet, which no status removes.
- **The sixth answer** saves nothing directly. Its follow-up (about 0.55M) was mostly context
  reads about the receiver's type, which no status removes. With
  [owner question 2](#9-owner-questions) answered the other way, it would be `textual` with one
  candidate, and might save part of that.

**References, later** ([section 4](#4-references)). The two 693-document answers had about 81k
tokens of verification greps that found nothing new. Most of their larger follow-up found
unfetched rows, which a paging marker addresses, not a status.

**What it does not move.** The largest remaining follow-up is context reads for attributes
Trellis doesn't return, and greps that stand in for paging (about 0.84M found only unfetched
rows). Each needs its own fix.

**Re-measure.** The build reports, on this repository with the real binary:

- the incoming-calls status distribution;
- the `causes` histogram for a sample of targets, as #1762 did.

The next benchmark measures the token effect.

## 9. Owner questions

1. **Ratify `textual`** as a public status of incoming-calls completeness, with the promise in
   [1.1](#11-the-promise), the causes in [1.5](#15-what-each-gap-document-holds) and the
   "not promised" list in [1.7](#17-not-promised). **Recommended: yes.**
2. **A code spelling in a gap:** `partial` with a candidate (recommended, the issue's rule), or
   `textual` with a candidate.
   - **For `partial`:** `textual` then means "Trellis believes the rows are all the sites".
     A likely missed site, such as a real call passed to a test macro, never hides behind it.
   - **For `textual`:** the candidate is listed, so a text search still finds nothing more, and
     the benchmark's sixth answer would flip.
   - **Recommended: `partial`.**
3. **The `partial` label on a `textual` answer:** keep `true` (recommended), since the label
   means "no proof of absence", or set it to `false`.
4. **Aliases in the name set for calls:** not in 0.3 (recommended). They would make `textual`
   stricter than `complete` about renames ([1.3](#13-the-name-set)). Revisit them together with
   lifting the `aliases` limit, using #1789's inventory.
5. **References:** defer `textual` to #1789's fallback probe (recommended), and when it lands,
   accept two things for `textual` only:
   - #1789 section 4's witness test, for unproven sites;
   - the narrower set of inputs that open N(M) ([section 4](#4-references)).
6. **The residual risk** of [1.7](#17-not-promised): an uncaptured file reached only through a
   macro defined outside the searched documents. **Recommended: accept it**, stated in the
   "not promised" list. The alternative is to make every user-macro literal block `textual`,
   which keeps today's floor.
7. **The include-path rule** of [2.2](#22-companion-leading--in-an-include-path): land it first,
   on its own, as a #1738 precision fix under supervisor ratification. **Recommended: yes.** It
   is sound for `complete` too, and the calls estimate depends on it.
8. **Call graphs:** `complete` and `partial` only in 0.3 (recommended). A per-hop `textual`
   needs a multi-name test and a per-hop summary.
