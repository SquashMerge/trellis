# Design note: a `textual` completeness status with in-gap candidates (#1795)

**Status:** Ratified by the owner on 2026-12-20, with the rulings recorded in
[section 9](#9-owner-rulings). The owner ratified `textual` with question 10's unverified
`OUT_DIR` exception, under Prime's conditions, and accepted every other recommended answer.
Prime cleared the design at `1fcb9d88`. The amendment text is in [section 6](#6-contract); it
is written into `docs/amendments/` with the build.

**Build order** (owner, question 7): #1802 lands first. It carries the include-capable gap
corrections and the direct leading `..`. Then #1795 lands, after #1790.

**This revision answers trellisbot at `8f2815f7`.** It keeps the question 10 witness when a
stronger include signal wins. Each document keeps a qualifying-include flag, and the first
one's place, apart from its strongest include class. So `unverifiedIncludes` is 1 for a document
whose cause is `include` because of another signal, even on a `partial` answer. The histogram and
blocking rule are unchanged, and P8 adds the control ([1.5](#15-what-each-gap-document-holds),
[3.1](#31-shape)).

**The revision before answered Prime's HOLD at `deaf3dae`** (issuecomment-7888654066).
The answer can rely on the question 10 exception while its one-cause histogram shows
`literal`, which outranks `unverifiedInclude`. So the disclosure now has its own count,
`unverifiedIncludes`. It counts every document holding a qualifying include, whatever that
document's cause, and it drives:

- the `gaps` sample;
- the note's "Unverified" clause;
- the warning.

It fits the unchanged 4,608-byte budget ([3.2](#32-bounds)), and P8 adds the mixed case.

Prime also confirmed the C3 carve-out's premise: stable rustc rejects, with E0659, an item-level
import that would re-bind `include`, `concat` or `env` for the include that brings it in.

**The revision before recorded the owner's rulings.** Question 10 replaces the fail-closed `OUT_DIR`
rule with an explicit exception, under Prime's conditions (issuecomment-7888108837). It is
described in [1.5](#15-what-each-gap-document-holds), signal 2.

- **For `textual`:** a plain descending direct `OUT_DIR` include is `unverifiedInclude`. It
  doesn't block `textual`.
- **For `complete`:** it stays an all-name gap.
- **How it is exposed:** as an unverified include beyond the textual claim, not as proof that
  the output was generated.

[Section 8](#8-expected-effect) is recomputed.

**The revision before answered Prime's HOLD at `8b843d05`.** Each answer took the fail-closed
option:

- **A renamed `include` blocks at the rename.** An import that renames `include`, anywhere in
  the captured revision, blocks every answer, at the rename itself
  ([1.5](#15-what-each-gap-document-holds), signal 6). Prime's two-file, literal-free control is
  a test.
- **Every `OUT_DIR` include blocked.** A descending suffix doesn't prove the bytes were
  generated: an output symlink can point back into the checkout. The owner's question 10
  ruling later admitted the plain shape as `unverifiedInclude`, which doesn't block `textual`.
- **One byte budget bounds the whole summary.** It covers candidates, gap samples, note and
  warnings, with fixed caps per field and one total cap. The note and warning interpolate no
  name and no path. Anything that doesn't fit is `partial` (`bounds`). Owner ruling 9 accepts
  the exact bound ([3.3](#33-bytes)).
- **Two smaller fixes.** The direct leading `..` needs a captured *and searched* target. The
  producer-page exclusion covers a pinned last page too.

**The first revision answered Prime's HOLD at `9481c2ee`.** Where there was a choice, it took
the simplest sound rule, which is to fall back to `partial`, over new machinery:

- **What candidates name.** A candidate names a *matched document*, with one sample place.
  The promise says so. Producer-only pages stay `partial`, and a pinned last page proves the
  relation, not that earlier pages were fetched ([1.1](#11-the-promise),
  [1.6](#16-the-status-rule)).
- **The include rules close holes in `complete` too.** The include-capable signals Prime
  compiled are now gap signals for both statuses, so an old `complete` can't skip them
  ([1.5](#15-what-each-gap-document-holds)). They are:
  - the word `include` passed to a user macro;
  - `$m!`;
  - any `mod` in a macro;
  - any `include!` inside a macro;
  - an `OUT_DIR` path with `..`. (The current revision blocks every `OUT_DIR` path.)
- **The leading-`..` fix is direct only.** It applies only to a direct `include!("../…")`
  written in the document itself ([2.2](#22-companion-leading--in-a-direct-include)).
  `included` accounts for text, not for row equivalence.
- **References ratify nothing narrower.** They reuse #1789 unchanged, and this note asks for
  no narrower alias or witness rule ([section 4](#4-references)).
- **Bytes are charged.** Candidates are charged against a fixed byte budget. A `literal`
  document that doesn't fit makes the answer `partial` (cause `bounds`). The note says which
  part of #1790's payload rule this supersedes, and by how much ([3.3](#33-bytes)).

**Composes with:**

- **#1790** (PR #1796, being built): the A′ marker `list:{scope?, status, gapDocuments}` on a
  list's first row. `textual` is one more `status` value for the callers marker only, and the
  marker's 82-byte maximum is unchanged ([3.4](#34-the-a-marker-the-fitters-and-the-caps)).
- **#1788** (design on PR #1792, build on PR #1799): literal-inert macros. This note reuses
  #1788's masks as they are proved, and keeps its C4 all-name fallback for macro-loaded
  modules. Its proofs remove gap documents, which promotes `textual` to `complete`
  ([section 2](#2-relation-to-complete)).
- **#1789** (design on PR #1791): the target's name set N(M) and its fallback probe.
  References need that probe, unchanged, before any reference `textual` can be defined
  ([section 4](#4-references)).
- **#1793** (PR #1797): Rust reference-gap credit is withdrawn. Nothing here depends on it.

## Summary of decisions

1. **`textual` means "complete as far as the selected captured text can show".**
   - Every site Trellis can bind is listed.
   - Every searched document whose unmeasured source spells the target's name is named, with
     an `unverified` sample place, or else the answer is `partial`.
   - The promise covers only the pinned, selected, captured documents the answer searched. It
     is not a statement about a repository-wide or live grep.
2. **Order: `complete` > `textual` > `partial`.** `textual` has the same limits as `complete`,
   so a `complete` answer always meets its promise ([section 2](#2-relation-to-complete)).
3. **Only incoming calls in 0.3:** `trellis_incoming_calls` and Explore's declaration `callers`
   sections. Outgoing calls, call graphs and every references answer keep `complete` and
   `partial`, and their schemas don't advertise `textual`.
4. **The name set for calls is the declared name.** Resolved aliases stay the `aliases`
   limit, as they are for `complete` ([1.3](#13-the-name-set)).
5. **Every gap document gets one cause** from a closed list.
   - `unread`, `include`, `alias`, `name` and `bounds` keep the answer `partial`.
   - `literal`, `unverifiedInclude`, `included` and `macroText` don't.
6. **A conservative correction to the existing gap test** (#1802). Include-capable signals
   that today's probe misses become gap signals for `complete` and `textual` alike
   ([1.5](#15-what-each-gap-document-holds)):
   - the word `include` passed to a user macro, or used as a macro name that isn't the proved
     built-in;
   - `$m!`;
   - any macro-emitted `mod`;
   - any `include!` inside a macro;
   - every `OUT_DIR` path, for `complete`. For `textual`, only a plain descending direct one is
     the non-blocking `unverifiedInclude` (owner ruling 10);
   - any import that renames `include`, anywhere in the revision.
7. **A literal in a user macro that spells the name is a candidate, not a blocker.** A
   literal that doesn't spell it is `macroText`, which isn't promised.
8. **A code spelling in a gap keeps `partial`.** It is still named as a candidate. This is
   the issue's rule, ratified as [owner ruling 2](#9-owner-rulings).
9. **References stay `partial` until #1789's fallback probe is built.** A reference
   `textual` then needs its own, separately ratified promise ([section 4](#4-references)).
10. **The whole summary is charged against a 4,608-byte budget,** with fixed caps per field:
    2,048 bytes for candidates, 1,024 for gap samples and 640 for the note. Each warning copy
    is capped at 256 bytes. A `literal` document whose row doesn't fit is `bounds`, so the
    answer is `partial` ([3.2](#32-bounds)).
11. **`toolVersion` is provisionally 75,** after #1790's 74. The supervisor assigns the batch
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

> Search the **searched documents' captured text at the answer's basis** for the declared name,
> by token, outside comments and plain string literals. The search finds no occurrence in
> unmeasured source except in the documents that `gapCandidates` names.

Each named document has one sample place: its first in-gap occurrence. **Further occurrences
in a named document are not listed, and the promise doesn't claim they are.** The agent is
told which documents to look at, not every line.

**Measured source** is handled by the relation's model:

- each name-matched call there is a listed row;
- or it is left out and counted (`boundElsewhereOmitted`, `pointsElsewhereOmitted`, which
  `includeElsewhere:true` lists);
- or it is a non-call mention, which is not a site under the existing `limits`.

**What the promise does not cover.** It is about the selected captured documents at the
basis. A checkout-wide or live text search can also see:

- files Trellis didn't capture or didn't search;
- files changed since the basis;
- files that a macro defined outside the searched documents brings in.

These are not covered ([1.7](#17-not-promised)).

**A page and the relation.** The promise is about the whole relation. A page carries it only
when its counts cover the whole relation:

- **An offset-0 page** does, unless it was cut.
- **A pinned last page** (#1700) does. Its recount proves the relation at the pinned basis. It
  does not prove the agent fetched the earlier pages; their rows are still on those pages.
- **Any other page** is `partial`.

A `segment:"producer"` page is `partial` on every page, offset 0 and a pinned last page
included, because it doesn't read the native scan (#1690).

**Terms.**

- The **searched documents** are those #1674 already probes: the searched scope at the basis,
  with Explore's source filter.
- **Plain string literals** are the ones #1738 and #1788 blank, as each is proved and built:
  literals in proved list macros and literal-inert local macros, in attributes, in
  `macro_rules!` bodies and in `matches!` patterns, and lone format strings. A literal that
  those rules keep as code (one in a user macro, or in a poisoned document) is not plain. It
  is searched, and a match in it is a `literal` candidate ([1.4](#14-what-spells-means)).

### 1.2 Where it applies

| Answer | Status values |
|---|---|
| `trellis_incoming_calls` | `complete`, `textual`, `partial` |
| Explore `callers` of a declaration (`meta.native.incoming.completeness`) | `complete`, `textual`, `partial` |
| `trellis_outgoing_calls`, Explore `callees` | `complete`, `partial`. There is no name to test (`Probe::CallWithin`). |
| `trellis_call_graph`, both directions | `complete`, `partial`. Each hop has its own name, and the benchmark's caller graph really did spell node names in 14 gap documents. |
| `trellis_references`, Explore `references` and observed users | `complete`, `partial` ([section 4](#4-references)) |
| Find, declarations, `referenceCoverage` (#1684) | unchanged |

The [gap-signal correction](#15-what-each-gap-document-holds) applies to every probe that uses
#1674's name or reference test, whatever its status values.

### 1.3 The name set

For incoming calls, N is the **declared name** that #1674's `Probe::Name` already uses, with
#1674's other-spelling rules:

- a non-ASCII byte, for a non-ASCII name;
- the Kelvin sign, for a Rust name with a `K`;
- a backslash, in Java, JavaScript and TypeScript (since
  [#2080](../amendments/mcp-readonly-pilot-contract/2080-escaped-names.md), only a `\u` escape);
- any non-ASCII byte, in Python.

A qualified call spells its last segment, so module path segments add nothing for calls.

**Resolved aliases are not added in 0.3.**

- **It would make `textual` stricter than `complete`.** Incoming calls don't list a call
  through a rename in measured code: that is the `aliases` limit, which `complete` carries too.
  Probing gaps for alias spellings while measured alias calls stay unlisted would make
  `textual` stricter than `complete`.
- **A rename written in a gap is already caught.** It spells the name, so it is `alias`.
- **The benchmark had no rename of any target.**
- **Where an alias inventory belongs.** #1789 builds one. Calls can adopt it when the `aliases`
  limit is lifted, which is a relation change ([owner ruling 4](#9-owner-rulings)).

### 1.4 What "spells" means

The match is #1674's identifier-boundary test, run on each opaque Rust region's calls mask
(#1738, with #1788's masks as they land), and on the whole text of a whole-document gap.
`textual` classifies each match:

- **Comments** never match. They are blanked.
- **Plain string literals** never match. They are blanked.
- **Code.** A match outside every literal is `name`, or `alias` when it is followed by `as`.
  Code includes:
  - an identifier passed to a user macro;
  - a `name = value` format argument's name;
  - the text after an uncertain token boundary, which #1738 keeps as code.
- **A literal kept as code.** A match inside one is `literal`. Both the raw text and, when the
  literal has escapes, its decoded value are matched.
- **Whole-document gaps** have no masks: parser recovery, walk bounds, a kept file module, a
  failed tuple, and every non-Rust document. Any match there, comments included, is `name`.

**Literals in user-macro arguments** are what #1738 means by "could hold any name": the macro
could forward the literal to `include!` or build an identifier from it.

- **A literal that spells N** is named as a `literal` candidate. A text search matches it, so
  it is listed.
- **A literal that doesn't spell N** is `macroText`. No search for N matches it. Forwarding it
  to `include!` from inside the searched documents takes one of the include-capable signals of
  [1.5](#15-what-each-gap-document-holds), which blocks. Forwarding it from a macro defined
  outside them is the stated limit of [1.7](#17-not-promised).

### 1.5 What each gap document holds

Each gap document gets exactly one cause. When several apply, the first in this order wins.
The counts sum to `gapDocuments`.

| Cause | The document holds | Status effect | Named in |
|---|---|---|---|
| `unread` | everything: it was admitted without its text (#576) | `partial` | `gaps` |
| `include` | an include-capable signal (below) | `partial` | `gaps` |
| `alias` | N in unmeasured code, followed by `as` | `partial` | `gapCandidates` |
| `name` | N in unmeasured code | `partial` | `gapCandidates` |
| `bounds` | N only in kept literals, but its candidate row didn't fit ([3.2](#32-bounds)) | `partial` | `gaps` |
| `literal` | N only inside literals that a user macro keeps | none | `gapCandidates` |
| `unverifiedInclude` | a direct `include!(concat!(env!("OUT_DIR"), "/a/b.rs"))` with a plain descending suffix, and no other cause above. Its destination is unverified (signal 2). | none for `textual`; an all-name gap for `complete`; beyond the claim | `gaps` |
| `included` | a direct `include!` of a captured, searched document whose own text spells N ([2.2](#22-companion-leading--in-a-direct-include)). The occurrence is searched in that document. | none | — |
| `macroText` | none of the above. Only literals a user macro keeps, or a poisoned document's literals, none spelling N. | none; not promised | — |

**Include-capable signals.** A document holding any of these could bring in text Trellis did
not read. It is a gap document for every name and reference probe, so `complete` sees it too,
and its cause is `include`. Signals 1–5 and 7 are read in a searched document's gap regions.
Signal 6 is read across the whole revision.

1. **A built-in `include!` that isn't direct.** Direct means written in the document itself,
   not inside a `macro_rules!` body or any macro's token tree. Rust resolves a macro-relative
   include from the *invocation*: Prime compiled a definition in `src/defs/relay.rs` with
   `include!("../piece.inc")` that, invoked from `src/main.rs`, reads `piece.inc` at the
   checkout root.
2. **A direct `include!` that the lookup doesn't follow:**
   - every computed path, `OUT_DIR` ones included, except that the exact shape below is
     `unverifiedInclude` for `textual`;
   - a path outside the checkout, or one whose target isn't captured and searched;
   - a `..` that [2.2](#22-companion-leading--in-a-direct-include) doesn't admit;
   - a spent include budget.

   **Why `OUT_DIR` blocks.** Prime compiled two controls:
   - `include!(concat!(env!("OUT_DIR"), "/../../../../../src/piece.inc"))`, which reads
     checkout source;
   - the plain descending `include!(concat!(env!("OUT_DIR"), "/piece.inc"))`, with
     `piece.inc` in a Cargo-shaped output directory as a symlink to `src/piece`.

   Neither the syntax nor capture proves where the bytes come from. So every `OUT_DIR` include
   is an all-name gap for `complete`. A later proof, such as one that reads the output
   directory's contents into the capture, could relax that.

   **The owner's question 10 exception, for `textual` only.** One shape is
   `unverifiedInclude` instead of `include`. The include must be direct, and exactly
   `include!(concat!(env!("OUT_DIR"), "<literal>"))`, with:
   - `include!`, `concat!` and `env!` all proved built-ins under #1738's identity rules, as
     #1788 amends them. There is one carve-out: #1788's C3 makes a document binding-open
     because of an item-level `include!`, and that include doesn't count against **its own**
     identity. Its expansion can't re-resolve its own path or its eagerly expanded arguments
     without rustc's E0659 ambiguity error. That is the premise #1788's A2 relies on. Prime
     confirmed it on stable rustc: an item-level import that would re-bind `include`,
     `concat` or `env` for that include is rejected with E0659. The build keeps the compiled
     control as a test (P8). Every other binding-open or poisoning trigger in the document
     still applies. If a later stable rustc accepts the control, the carve-out is dropped and
     the shape is `include`. **Not built (#1810 review):** E0659 does not rule out a
     `macro_rules! include` bound beforehand from an uncaptured `#[macro_use]` module, so the
     build keeps #1802's blocking and the item-level shape is `include`;
   - a literal that starts with `/` and whose segments are all plain names (no `.`, no `..`,
     no empty segment);
   - no escapes in the literal.

   **Prime's conditions apply:**
   - **It is unverified, and always disclosed.** It is exposed as an include beyond the
     textual claim, never as proof that the output was generated. The summary's
     `unverifiedIncludes` counts every document that holds one, **whatever that document's
     cause**. A document can also be `literal`, say, which wins the one-cause histogram, and
     the count still shows the include. Each such document is sampled in `gaps`, and the note
     and the warning name the count.
   - **It adds no bytes to the selected captured documents.** If the destination is among
     them, it is searched there in its own right. If it isn't, the promise excludes it.
   - **It blanks nothing.** The scan of the region is unchanged, and a spelling that the
     ordinary rules keep stays a match.
   - **It swallows no blocker.** It is the document's cause only when no blocking cause and
     no candidate cause applies, so every independent blocker in the same document wins.
   - **It supports no absence claim beyond the textual one.** It doesn't support "these are all
     the calls", nor any repository-wide or expanded-call statement.

   Any other `OUT_DIR` shape stays `include`: a `..` or `.` segment, a macro-relative use, or a
   qualified or shadowed `concat!` or `env!`.
3. **A direct `include!` that is followed, but whose target text carries any signal on this
   list** (an unread, unfollowed or unsought target), at any depth. The include summary
   propagates them.
4. **The word `include` used other than as the proved built-in.** That covers:
   - the word in code inside a user macro's token tree or a `macro_rules!` body. Prime compiled
     `macro_rules! invoke { ($m:ident) => { $m!(stringify!(piece)) }; }` with
     `invoke!(include)`, which loads an uncaptured file, though neither region holds the target
     or a literal;
   - the word as the name of a macro that isn't the proved built-in, such as `facade::include!`
     or `helper::include!`.

   The word as an expression inside a proved list macro's tokens isn't a signal.
5. **A metavariable in macro-name position (`$m!`) in a `macro_rules!` body.** It can invoke
   `include!`, `stringify!` or any other macro with tokens it is given.
6. **An import that renames `include`, anywhere in the revision.** The rename blocks where it
   is written, in measured code too.
   - **The case.** Prime compiled `pub use std::include as inc;` in `facade.rs`, and
     `facade::inc!(stringify!(piece))` in a second searched document. That loads an uncaptured
     `src/piece`. The facade's re-export is measured. The consuming gap has no literal, no
     `include` token and no target name.
   - **The rule.** Each selected document of the revision that holds the token run `include`,
     `as`, identifier outside comments and literals (a `use` leaf, grouped trees included, or
     any such run in a macro's tokens) is a gap document with cause `include`, sampled at the
     rename. It counts in **every** name and reference answer of the revision, whether or not
     the answer searches it, since a document that can reach the rename may not spell it.
   - **The inventory.** It is computed once per pin, memoized beside the reference base, by
     one token scan of the selected Rust documents' captured text. The scan first looks for the
     bytes `include`, so most documents cost one substring search. A deadline that cuts it
     fails the answer with the retryable `deadline_exceeded`, as #1789's Pass A does.
   - **Unreadable documents.** A selected Rust document admitted without its text, anywhere in
     the revision, can't be scanned, so it counts as `unread` in every answer.
   - **Narrowing it** needs a proof of which invocations can reach the rename. That is left
     for a later design.
7. **Any `mod` token in a macro's tokens or a `macro_rules!` body.** This is #1788's C4,
   all-name fallback, kept as is.
   - Prime compiled a macro emitting `mod outer { mod hidden; }`, which loads
     `src/outer/hidden.rs` even when `src/hidden.rs` exists.
   - So no module file is assumed from a plausible path. A later design could prove the
     effective module directory.

**Signals 1, 4, 5 and 6, and signal 2 for non-plain `OUT_DIR` paths, correct today's gap
test.** #1674's probe and #1738's
include rule count name matches, kept strings and include records. They follow a plain-literal
`include!` inside a macro body from the *defining* document, and they ignore a bare `include`
token and a renamed import. So Prime's controls can be `complete` today. Under this note they
are gap documents for `complete` and `textual` alike. The amendment states the correction to
#1738, and #1802 tracks it as its own change.

**One pass, no fast path.** The classifier runs over every opaque region of every searched
partial or failed document, the same set #1674 reads. It adds the revision-wide signal-6
documents from the pin's inventory. Status is decided after that. A zero gap count from the old
matching rule is never taken as proof that no signal is present.

**The cost.** `DocumentRegions::first` already walks the masks and include summaries. The
classifier walks them once and keeps, per document:

- the earliest `name` or `alias` occurrence;
- the earliest `literal` occurrence;
- the strongest include class;
- **independently of that class**, whether the document holds a qualifying unverified `OUT_DIR`
  include (signal 2, question 10), and the first one's place.

The last record is kept even when a stronger include signal in the same document wins the
document's cause, for example an unresolved computed include that makes it `include`. So
`unverifiedIncludes` and its `gaps` sample never depend on which cause won. A qualifying include
counts only where it is written in the probed document itself. One in followed included text
reaches the includer as `include`, like any other signal in that text.

The scanner records grow:

- `Scan` records each kept literal's range and signals 1, 4, 5 and 7.
- `Spelled` splits its `any` into `include` and `keptLiteral`, and its words into code and
  literal words.
- A per-pin rename inventory holds signal 6.

The include walk, its bounds and its deadline checks are unchanged.

### 1.6 The status rule

`complete` keeps #1674's and #1700's rule: `truncated` is false, the counts cover the whole
relation, `unprovenSites` is 0 and `gapDocuments` is 0. Under the corrected gap test,
`gapDocuments` also counts documents that hold an include-capable signal.

Otherwise, `textual` holds exactly when all of these hold:

- `truncated` is false;
- it is not a `segment:"producer"` page;
- the counts cover the whole relation: the page starts at offset 0, or it is a pinned last page
  (#1700);
- no gap document is `unread`, `include`, `alias`, `name` or `bounds`.

Everything else is `partial`.

`unprovenSites` may be above 0 in a `textual` answer:

- **Listed unproven callers** (`pointsHere`, `noTarget`) are rows. Without a selected producer
  every caller is unproven, so such an answer can now be `textual`.
- **Unproven callers left out by #1638** are counted in `pointsElsewhereOmitted`. The note says
  that `includeElsewhere:true` lists them.

### 1.7 Not promised

A `textual` answer doesn't promise sites that the searched captured text never spells as the
name.

- **Names a macro builds** from tokens or literals (`paste!`, `concat_idents!`,
  `${concat(…)}`). These are counted as `macroText`.
- **Output of macros defined outside the searched documents.** That covers a dependency's
  macros, procedural macros (`procMacros`), and checkout macros that an Explore source filter
  or another scope leaves out. Through such a macro, a literal can bring in a file Trellis
  never captured. A repository-wide grep could match that file; the promise is about the
  selected captured text. This is [owner ruling 6](#9-owner-rulings).
- **Macros reached through another document without a rename of `include`.** For example, a
  forwarding `macro_rules!` that a dependency defines and a searched document re-exports.
  A rename of `include` itself always blocks (signal 6).
- **Calls through renames, re-exports, function values, dynamic dispatch and implicit calls.**
  These are the existing `limits`.

An include, include rename or module that Trellis observes in the captured text, with a
source it can't prove, is never on this list. It is `include`, and it blocks. The one owner
exception is the plain direct `OUT_DIR` include (`unverifiedInclude`, signal 2). It doesn't
block `textual`, but it is named as an unverified include beyond the claim. It is not "not
promised" in the sense of the items above, and it is never treated as verified output.

### 1.8 How the issue's partial causes map

| The issue's cause | Here |
|---|---|
| A gap spells the target | `name`, `partial`, named as a candidate |
| A gap spells an alias | An `as` rename in a gap is `alias`. A resolved alias elsewhere is the `aliases` limit (1.3). |
| An alias or glob of the target in a gap | A glob doesn't rename, so for calls it changes nothing. For references, see section 4. |
| An `include!` that couldn't be followed | `include`, and also the wider set of include-capable signals in 1.5 and every rename of `include`. A plain direct `OUT_DIR` include is `unverifiedInclude`: it doesn't block `textual`, and it is a gap for `complete`. |
| A proc-macro attribute in scope | **Not a cause.** It is the `procMacros` limit, as for `complete`. Its arguments are gap text and are probed. A checkout proc macro's own source is probed when it is searched. |
| Paging, size and deadline bounds | `truncated`, an unpinned later page or a producer page: `partial`, with today's note. A candidate row that doesn't fit the summary budget: `bounds`. A deadline fails with the retryable `deadline_exceeded`, never with an answer. |
| Unread documents | `unread`, `partial` |

## 2. Relation to `complete`

**`textual` is weaker than `complete`.** With the corrected gap test, a `complete` answer has
no gap document, so it has no cause and no candidate, and it meets the `textual` promise.
`textual` keeps every limit of `complete`. That is why a proc-macro attribute and a resolved
alias are not blockers.

**The include-capable signals are not `textual`-only blockers.** They are gap signals for both
statuses (1.5), so no answer can be `complete` while holding one.

**`textual` is stronger than `partial`.** A `partial` answer either has a place it can't
account for, or doesn't cover the whole relation.

**The status is computed in order, after the single classifier pass:** `complete` first, then
`textual`, then `partial`.

### 2.1 #1788 promotes `textual` to `complete`

This note reuses #1788's masks as they are proved and built. It doesn't depend on any rule
#1788 hasn't ratified.

- **#1788's A and B** (literal-inert local macros, and qualified ecosystem macros) blank
  literals that #1738 keeps today. A `macroText` document whose only kept literals become
  plain stops being a gap document.
- **#1788's C3** (binding-open documents) keeps literals as code. Those are still `macroText`
  or `literal`.
- **#1788's C4** (macro-loaded modules) is include-capable signal 7.

When the last non-blocking gap document is gone, and no site is unproven, the answer is
`complete`. On this repository that needs #1788's D, or R1-based call credit, for the nine
documents that use `selected_ensure!` from another document. Until then those nine are
`macroText`.

Tests that #1788 adds asserting `partial` from a non-spelling user-macro literal alone become
`textual` tests ([7.3](#73-rewritten-tests)).

### 2.2 Companion: leading `..` in a direct include

#1738 refuses any `include!` path with a `..` segment, because "a symbolic link may lead
elsewhere than the lexical path". For a **direct** include that refusal is broader than it
needs to be:

- **The anchor is proved.** A direct `include!` resolves from the directory of the document
  it is written in.
- **That directory is real.** Capture never walks a symlink and never admits one as a source
  (`src/capture.rs`), so the directory of a captured document is a real directory, reached
  through real directories. A leading `..` steps out of it to its real parent.

**The rule.** It applies only to an `include!` written directly in the document (1.5, signal
1), whose argument is one plain literal:

- its leading `../` segments are followed, no higher than the checkout root;
- the rest of the path only descends;
- the joined path must name a captured, read document of the same revision, source set and
  language, **that the answer searches**.

Then it is looked up as a descending path is. A target that is captured but not searched by
the answer isn't followed, and the include is a gap (signal 2).

**Anything else stays a gap.**

- an include inside a macro, where the anchor is the invocation (Prime's control);
- a `..` that isn't leading (`link/../piece.rs`, #1762's symlink fixture);
- a computed path.

**Checked against Prime's six controls.** None is admitted:

| Control | Why it isn't admitted |
|---|---|
| `invoke!(include)` | Not an `include!` literal; it is signal 4 |
| `OUT_DIR` with `/../…` | A computed path; signal 2 |
| `OUT_DIR` with a plain suffix, through an output symlink | A computed path; signal 2 |
| A nested macro-emitted `mod` | Not an include; signal 7 |
| A macro-relative `include!("../piece.inc")` | Not direct; signal 1 |
| `pub use std::include as inc;` and `facade::inc!(stringify!(piece))` | Not an `include!` literal; the rename is signal 6 |

**What `included` means.** A followed direct include whose target is a searched document
accounts for that target's **text**. The occurrence is searched there, and is a row, a
candidate or a cause of that document. It doesn't claim that the target's own measurement
equals the included occurrence's owner, role or count; #1738 says expressly that it may
differ. So `included` is non-blocking for `textual` only. For `complete` it stays a gap
document, as #1738 has it.

**Why it matters.** This repository, and the benchmark's older revision of it, has two test
documents that directly `include!("../build/….rs")`. Without this rule, both are `include` in
every incoming-calls scope, and every calls answer there is `partial`. The rule is necessary
there, but not sufficient: [section 8](#8-expected-effect) explains the `OUT_DIR` fixture.

**Scope.** The rule is sound for `complete`, for every probe that follows includes. The
supervisor can ratify it as a #1738 precision fix, the route #1738 took, and it can land on its
own first ([owner ruling 7](#9-owner-rulings)).

## 3. Candidate rows

### 3.1 Shape

The incoming-calls completeness summary (`data.completeness`, and Explore's
`meta.native.incoming.completeness`):

```
completeness:{status:"complete"|"textual"|"partial", truncated:boolean, boundSites:UInt,
  unprovenSites:UInt, gapDocuments:UInt, unverifiedIncludes:UInt,
  gaps:[{path:Path,line:UInt,cause:"unread"|"include"|"bounds"|"unverifiedInclude"}]
    (at most 3, at most 1,024 encoded bytes),
  causes:[{cause:Cause,count:UInt}] (at most 9),
  gapCandidates:[{path:Path,line:UInt,cause:"name"|"alias"|"literal",
    region:"macro"|"attribute"|"macroRules"|"format"|"include"|"document",
    unverified:true}] (at most 8, at most 2,048 encoded bytes),
  limits:[code], note:Text (at most 640 encoded bytes)}
  (the whole object: at most 4,608 encoded bytes)
```

**`causes`** counts the gap documents by cause, most documents first, then by code. The counts
sum to `gapDocuments`.

**`unverifiedIncludes`** counts the gap documents that hold a qualifying unverified `OUT_DIR`
include (signal 2), whatever their cause in `causes` and whatever the answer's status. It is the
question 10 disclosure, a structured count read from each document's independent record
([1.5](#15-what-each-gap-document-holds)), not from the cause histogram. It is 0 exactly when no
searched document holds such an include.

- **On a `partial` answer it is still counted.** Take a document holding both a qualifying
  include and an unresolved computed include: its cause is `include`, the answer is `partial`,
  and `unverifiedIncludes` is 1.
- **Only the note's textual-only clause is absent there.** The "Unverified" clause is left
  out of a `partial` note, as section 5 says. The count and its `gaps` sample, when it fits, are
  not.

**`gaps`** takes, in this order, the first 3 samples that fit its byte cap
([3.2](#32-bounds)):

1. the blocking documents with no candidate row (`unread`, `include`, `bounds`), each at its
   first place;
2. every document `unverifiedIncludes` counts, at its include, with cause `unverifiedInclude`,
   whatever its own cause.

- On a `complete` answer it is empty.
- On a `textual` answer it holds only `unverifiedInclude` samples: the unverified includes
  beyond the claim.

- That drops #1674's rule that `gaps` samples the first gap documents of any kind. In the
  benchmark, the sampled place was a `macroText` floor document, which no agent opened.
- That rule isn't a correctness or stability rule, so its tests are rewritten.

**`gapCandidates`** names each `name`, `alias` and `literal` document once, at its first such
occurrence, in path order, within the bounds of [3.2](#32-bounds).

- `line` is counted from the document's leading bytes, as #1674's samples are.
- `region` is read from the gap's leading tokens:
  - `#` is `attribute`;
  - `macro_rules` is `macroRules`;
  - a lone string literal, or a format argument name, is `format`;
  - anything else is `macro`;
  - a whole-document gap is `document`;
  - an occurrence reached through a followed include is `include`, at the `include!`.
- **`unverified` is the constant `true`.** The flag travels with the row, so an agent that
  merges candidates into its own rows still sees it.

**Candidates never go in a row array.** Agents project rows to `path:line` pairs and count
them. A candidate there would become a caller in the agent's answer.

### 3.2 Bounds

**One budget for the whole summary.** Every field the summary can grow by has a fixed cap. The
caps are measured as encoded compact JSON, and JSON escapes count, so a path of control
characters uses its escaped length. Their sum is the total cap.

| Field | Cap | How it is kept |
|---|---:|---|
| Fixed fields: `status`, `truncated`, the four counts (`unverifiedIncludes` included), `limits` | 288 | By construction: closed values, 16-digit `UInt`s and six fixed limit codes; about 269 at worst |
| `causes` | 480 | By construction: at most 9 closed codes with 16-digit counts; about 403 at worst |
| `note` | 640 | By construction. The note is fixed text and integers only, with **no interpolated name or path** ([section 5](#5-wording)). A test asserts that the longest combination of clauses fits. |
| `gaps` | 1,024 | Filled in path order while a sample fits, at most 3 |
| `gapCandidates` | 2,048 | Filled in path order while a row fits, at most 8 |
| Keys and punctuation | 104 | By construction |
| **The whole summary** | **4,608** | The sum of the caps. A test asserts it at the worst case. |

**Each copy of the `coverageIncomplete` warning object, encoded whole (code, message and
provenance), is capped at 256 bytes.** Its message is fixed text, counts and cause codes, again
with no name or path ([section 5](#5-wording)). An
incoming-calls answer carries at most two copies: the envelope's and, in Explore, the
section's `meta.labels`.

**Filling order.**

1. The fixed fields, `causes` and `note`.
2. `gapCandidates`, in path order, one row per `name`, `alias` or `literal` document. A row is
   added while the list holds fewer than 8 rows and its encoded bytes, the row included, stay
   within 2,048.
3. `gaps`: first the `unread`, `include` and `bounds` documents, then every document
   `unverifiedIncludes` counts, each group in path order. A sample is added while the list holds fewer than 3
   samples and its encoded bytes stay within 1,024.

**A document whose candidate row isn't added:**

- **a `literal` document becomes `bounds`.** The answer is `partial`, and the document is
  sampled in `gaps` if a sample fits;
- **a `name` or `alias` document keeps its cause.** The answer is already `partial`.

So `textual` never depends on a candidate the answer didn't show. A sample left out of `gaps`
changes no status: every sampled cause is either blocking or `unverifiedInclude`, whose count
`unverifiedIncludes` and the note still carry. The document is still
counted in `causes`. Prime's 72,691-byte case (eight legal 1,510-byte escaped paths) gives no
candidate row, since one escaped row exceeds 2,048 bytes. Every `literal` document there is
`bounds`.

The candidates are not paged. Like `gapDocuments` and `gaps`, the summary covers the whole
searched scope and is the same on every page of one basis (#1700).

**Work.** Line numbers take at most 11 prefix reads per answer, up from 3: 8 candidates and 3
samples.

### 3.3 Bytes

On representative values (30-byte paths, four-digit counts), as compact JSON, after #1790
drops the note's fixed sentence:

| Summary | Bytes |
|---|---:|
| Today's `partial` floor answer: 3 `gaps` samples, the #1790 note | about 433 |
| The same answer as `textual`: `gaps:[]`, two `causes`, `gapCandidates:[]`, the new note | about 435 |
| `partial` with one `name` candidate | about 582 |

**Against #1790's fixed-retained-payload rule.** #1790's acceptance compares a response with
its pre-#1740 shape for the same retained rows and hints. Under it, every completeness header
must be no larger. #1795 changes the incoming header, so it **supersedes that rule for the
incoming-calls header and its warnings only**, with this exact bound:

- **The new header is at most 4,608 bytes,** and each of its at most two warning copies is at
  most 256 bytes.
- **So, for the same retained rows and hints, a response differs from its pre-#1740 shape by
  at most 4,608 + 2 × 256 = 5,120 bytes for each incoming-calls header it carries,** whatever
  the old header held. The old header, sample paths and warning text are never negative, so
  replacing them can't add more.
  - This covers Prime's 10,845-byte case of replaced sample paths. `gaps` is now capped at
    1,024 bytes, and no warning repeats a path.
- **The marker is unchanged**, and every other header keeps #1790's bound.

On representative values a `textual` answer without candidates is the same size as today's
`partial` answer. The 5,120 bytes are a worst case, not a typical one. This is
[owner ruling 9](#9-owner-rulings).

### 3.4 The A′ marker, the fitters and the caps

**The marker.** #1790's marker repeats `status` and `gapDocuments`:
`list:{scope:"nativeCalls", status:"textual", gapDocuments:n}`. `"textual"` is as long as
`"partial"`, so the 82-byte maximum is unchanged. Only the incoming-call row types advertise
`textual` in their marker. Outgoing-call rows and reference rows keep `complete|partial`.

**The fitters.** They charge the whole summary, candidates included, as they charge it today:

- the call-list fit reserves `data.completeness` before choosing rows, under the 65,536-byte
  response cap;
- Explore's section fit charges the `meta.native.incoming` header under the 24,576-byte page
  target and the 49,152-byte full-detail frame.

The summary is mandatory and never trimmed to make a row fit. It is at most 4,608 bytes, with
warnings of at most 256 bytes each (3.2), so the existing lone-row rules decide the edge
cases:

- **The summary and the first row fit:** the page proceeds as today.
- **Only the summary fits:** the existing lone-row path applies. The first row is emitted alone
  where that rule allows it, and otherwise the call is refused with the existing typed
  `response_too_large`. A page never advances without a row.
- **A zero-row page** (empty relation, or a terminal page) carries the summary, as today.

Paging from `nextOffset` still reaches the end without repeating or skipping a row: candidates
are the same on every page and never take a row's place.

## 4. References

**Decision: references keep `complete` and `partial` in 0.3.** A reference `textual` waits for
#1789's fallback probe (sections 1–3 of #1789), built as #1789 specifies. R1 isn't needed for a
syntactic status.

- **#1674's one-name probe isn't enough.** #1688 deliberately uses no name test (owner ruling,
  2026-12-17). Prime's condition for any shortcut was that its spellings provably cover the
  resolver. A file target has many names and aliases, and globs, keyword-only paths, `Self` and
  reach sites spell none of them.
- **#1789's N(M), alias inventory, macro chain summaries and name-free shapes are that test.**
  The fallback probe opens N(M) for unknown alias-producing inputs, and keeps unproven sites
  without a witness on #1688's rule.

**This note proposes no narrower rule for references.** The earlier draft suggested two
relaxations for `textual` only:

- letting proc-macro crates and untrusted macro chains stop opening N(M);
- applying #1789's section 4 witness test to unproven sites.

Both are withdrawn. A proc macro or generated alias can leave a *spelled* use in captured text,
under a name the inventory couldn't recover. Unresolved structural and reach witnesses are
#1789's to decide.

A reference `textual` needs its own promise, with its own disposition of those cases, ratified
separately when #1789's probe exists. Until then:

- `ReferenceCompleteness` and the reference markers are unchanged, and don't advertise
  `textual`;
- a test asserts that no references answer reports it.

The include-capable signals of 1.5 still apply to #1684's reference probe, since they correct
the gap test for every name and reference probe.

**Outbound answers** (`trellis_references`, Explore `out`) have no target to name. They never
report `textual`.

## 5. Wording

The analysis found that agents ignored the long note. Its "could hold a site" said nothing
about whether the name was there, though Trellis already knew it wasn't. The decisive token is
the status, which #1790 puts where projections keep it. The note's job is to say plainly what a
search of the same documents would add, and to name the scope of that claim.

**The note**, after #1790 drops the fixed limits sentence. It interpolates **no name and no
path**, only integers, so its size is bounded ([3.2](#32-bounds)). The places are in `gaps` and
`gapCandidates`, and the name is the one the agent asked for. The clauses come in this order;
those that don't apply are left out.

| Clause | When | Text (example) |
|---|---|---|
| Cut | `truncated`, an unpinned later page, or a producer page | today's #1700 and #1690 text, which holds only integers |
| Pinned | a pinned last page | "Counts cover the whole relation at the pinned basis; earlier pages hold the other rows." |
| Unproven | `unprovenSites` > 0 | today's text. When #1638 left out unproven callers, add: "N more name matches pointing elsewhere are unproven; includeElsewhere:true lists them." |
| Status | `textual`, no candidates | "In the 812 searched documents at this basis, no unmeasured code spells the name." |
| | `textual`, `literal` candidates | "In the 812 searched documents at this basis, the name appears in unmeasured source only in the macro strings of 2 documents (gapCandidates)." |
| | `partial`, candidates | "Unmeasured code spells the name in 2 documents (gapCandidates)." |
| | `partial`, `include` | "2 documents, 1 of them outside the searched documents, can bring in text Trellis did not read (see gaps)." The outside count appears only when it is above 0. |
| | `partial`, `unread` | "1 document was not read (see gaps)." |
| | `partial`, `bounds` | "3 more documents spell the name in macro strings than the summary lists." |
| | `complete` | today's text |
| Unverified | `textual`, `unverifiedIncludes` > 0 | "1 unverified OUT_DIR include is beyond this claim (see gaps)." It is driven by `unverifiedIncludes`, never by the cause histogram. |
| Unseen | `textual`, `macroText` > 0 | "Not seen: names that macros in 26 documents could build." |

On a `partial` answer the Unverified and Unseen clauses are left out; `causes` still counts
both.

**Two different counts.** The note's "searched documents" is the answer's own searched scope.
`gapDocuments` and `causes` also count the revision-wide blockers of signal 6: include renames,
and Rust documents admitted without their text, wherever they are. A revision-wide blocker
always makes the answer `partial`, so a `textual` note never mixes the two. A `partial` note
names how many of its `include` documents lie outside the searched documents.

A typical `textual` note is about 140 bytes, for example:

> In the 812 searched documents at this basis, no unmeasured code spells the name. Not seen:
> names that macros in 26 documents could build.

The longest combination, with every count at 16 digits, is about 554 bytes for `textual` and
580 for `partial`, under the 640-byte cap. A test asserts it.

**`limits`** are unchanged and fixed per relation: `aliases`, `functionValues`, `reExports`,
`dynamicDispatch`, `implicitCalls` and `procMacros`. What a `textual` answer adds to what isn't
promised (`macroText`) is carried by `causes`. The unverified includes beyond its claim are
carried by `unverifiedIncludes`.

**Labels.**

- **`coverageIncomplete`** is present exactly when `gapDocuments > 0` (#1674). For incoming
  calls, its message no longer repeats a path or the name. It is fixed text, counts and cause
  codes, and points at the summary's places. Each copy of the whole encoded warning object
  (code, message and provenance) is at most 256 bytes; the worst case is about 234.

  | Answer | Message |
  |---|---|
  | `textual` | "Unmeasured source in 26 documents; none spells the name in code." When `unverifiedIncludes` > 0, it adds: "; 1 unverified OUT_DIR include is beyond this claim (see gaps)." |
  | `partial`, with a blocking document | "Unmeasured source in 3 documents could hold a site of this answer (include 1, name 2); see completeness.gaps and gapCandidates." The two largest blocking causes are named. |
  | `partial`, with only non-blocking gap documents, on a page that doesn't cover the relation | "Unmeasured source in 26 documents; none spells the name in code; this page does not cover the whole relation (see note)." |

  Every other tool's `coverageIncomplete` message is unchanged.
- **The envelope's and the section's `partial` stays `true` on a `textual` answer.** The rule
  becomes `status != "complete"`. The catalog says "`partial:true` is no proof of absence",
  and a `textual` answer is no proof of absence either.

## 6. Contract

### 6.1 Amendments

Owner question 7 splits the contract text in two. #1802 lands first with the #1738 corrections,
under supervisor ratification. #1795's own amendment follows. It is owner-ratified, and it
relies on #1802's.

**#1802's amendment.** File:
`docs/amendments/mcp-readonly-pilot-contract/1802-include-signals.md`. It needs supervisor
ratification, and it changes no output shape.

> **Include-capable gaps (every name and reference probe).** An opaque Rust region could hold
> any name, for `complete` and every other status, when it holds any of:
>
> - a built-in `include!` inside a `macro_rules!` body or any macro's token tree;
> - a direct `include!` the lookup doesn't follow, including **every** computed path, those
>   built on `env!("OUT_DIR")` included;
> - a followed include whose target carries such a signal;
> - the word `include` in code inside a user macro's tokens or a `macro_rules!` body, or as the
>   name of a macro that isn't the proved built-in;
> - a metavariable in macro-name position in a `macro_rules!` body;
> - any `mod` token in a macro's tokens or body.
>
> **Include renames.** Every selected document of the revision that holds the token run
> `include` `as` identifier, outside comments and literals, is a gap document that could hold
> any name. It is sampled at the rename, in every name and reference answer of the revision,
> whether or not the answer searches it. Every selected Rust document admitted without its text
> counts the same way.
>
> This corrects #1738. #1738 followed a plain-literal `include!` in a macro body from the
> defining document, and it ignored the other signals.
>
> **Direct leading `..`.** A direct `include!` (not inside any macro) whose one plain literal
> starts with `../` segments is followed, no higher than the checkout root, when the rest only
> descends to a captured, read document of the same revision, source set and language that the
> answer searches. Any other `..` is a gap.

**#1795's amendment.** File:
`docs/amendments/mcp-readonly-pilot-contract/1795-textual-completeness.md`.

> # Amendment (#1795): a `textual` status for incoming calls
>
> - **Issue:** [#1795](https://github.com/SquashMerge/trellis/issues/1795)
> - **Owner ruling:** on 2026-12-20 the owner ratified `textual` with the design note's
>   question 10, under Prime's conditions, and accepted every other recommended answer:
>   - questions 2–6 and 8: a code spelling in a gap is `partial` with a candidate; `partial`
>     stays `true`; no aliases; no references or call graphs in 0.3; the residual risk is
>     accepted only under the pinned captured-text promise;
>   - question 7: #1802 lands first;
>   - question 9: at most 5,120 bytes per incoming-calls header.
>
>   See [the design note](../../design/1795-textual-completeness.md#9-owner-rulings)
> - **Date:** 2026-12-20
> - **Ratification:** Ratified by the owner on 2026-12-20
> - **Amends:** [#1674 the summary](1674-answer-completeness.md#the-summary),
>   [#1674 labels](1674-answer-completeness.md#labels),
>   [#1700 completeness of a page](1700-call-list-paging.md#completeness-of-a-page),
>   #1802's include-capable gaps *(its file)*, and #1790's marker and payload *(its file, once
>   merged)*
>
> `toolVersion` is **75** (previously 74, #1790), the merge batch's value.
>
> **The status.** The completeness of `trellis_incoming_calls`, and of Explore's declaration
> `callers` sections, adds `textual`.
>
> - **What it promises:** every name-matched site in measured source is listed, or counted as
>   left out with a way to list it. A token search for the declared name over the searched
>   documents' captured text at the basis, outside comments and the literals #1738 and #1788
>   skip, finds no occurrence in unmeasured source outside the documents that `gapCandidates`
>   names.
> - **What it covers:** only that captured text, not other files. It makes no claim that the
>   listed sites are all the calls.
> - **Other answers** keep `complete` and `partial`.
>
> **Causes.** Each gap document has one cause, the first that applies:
>
> 1. `unread`;
> 2. `include`;
> 3. `alias`;
> 4. `name`;
> 5. `bounds`: a `literal` document whose candidate row did not fit;
> 6. `literal`;
> 7. `unverifiedInclude`: the only signal is a direct, proved-built-in
>    `include!(concat!(env!("OUT_DIR"), "/…"))` whose literal holds only plain descending
>    segments and no escape;
> 8. `included`: a direct include of a captured, searched document whose own text spells
>    the name; the text, not the measurement, is accounted for there;
> 9. `macroText`.
>
> **`unverifiedInclude` (owner ruling 10).** It is an all-name gap for `complete`, as #1802
> has it. For `textual` it doesn't block, under these conditions:
>
> - its destination is unverified, and is exposed as an include beyond the textual claim, not
>   as generated output. `unverifiedIncludes` counts every document that holds one, whatever
>   its cause, and drives the `gaps` sample, the note and the warning;
> - a destination among the selected captured documents is searched there, and other bytes
>   are outside the promise;
> - it blanks no spelling the ordinary scan keeps;
> - it never takes the place of another cause in its document;
> - it supports no repository-wide or expanded-call absence claim.
>
> **Status rule.** `complete` is unchanged, over #1802's gap test. Otherwise the answer is
> `textual` when:
>
> - it is not truncated;
> - it is not a `segment:"producer"` page;
> - it covers the whole relation: offset 0, or a pinned last page (#1700);
> - no document is `unread`, `include`, `alias`, `name` or `bounds`.
>
> Otherwise it is `partial`. `textual` has the same `limits` as `complete`.
>
> **Summary.**
>
> - `gapCandidates` names each `name`, `alias` and `literal` document once, at its first
>   occurrence, in path order, as `{path, line, cause, region, unverified:true}`. A row is
>   added while there are fewer than 8 and the list stays within 2,048 encoded bytes. A
>   `literal` document whose row isn't added is `bounds`.
> - `unverifiedIncludes` counts the documents holding an `unverifiedInclude` shape, from a
>   record kept apart from the document's cause, whatever that cause and whatever the status.
>   A document whose cause is `include` because of another signal still counts. It is 0
>   exactly when no searched document holds such an include.
> - `gaps` samples, each with its `cause`, first the `unread`, `include` and `bounds`
>   documents, then every document `unverifiedIncludes` counts (as `unverifiedInclude`), each
>   group in path order: at most 3, within 1,024 encoded bytes.
> - `causes` counts every document, revision-wide blockers included, and the counts sum to
>   `gapDocuments`.
> - The note holds fixed text and integers only, at most 640 encoded bytes. Its
>   searched-document count is the answer's searched scope. It doesn't count revision-wide
>   blockers outside that scope; the `include` clause names those separately.
> - The whole summary is at most 4,608 encoded bytes.
>
> **Labels.** The envelope's and the section's `partial` is `status != "complete"`.
> `coverageIncomplete` keeps its rule. For incoming calls its message is fixed text, counts and
> cause codes, with no path or name. Each whole encoded warning object (code, message and
> provenance) is at most 256 bytes.
>
> **Marker and payload.** #1790's `list.status` may be `textual` on incoming-call rows only.
> For the same retained rows and hints, a response may exceed its pre-#1740 shape by at most
> 5,120 bytes for each incoming-calls header it carries: the 4,608-byte header and two
> 256-byte warning objects. Every other header keeps #1790's bound.
>
> **Unchanged:** outgoing calls, call graphs, every references answer, `referenceCoverage`,
> `limits`, the response caps and the lone-row rules.

### 6.2 Pointers

Each pointer is one line, placed right after the rule it changes:

- **#1674 [The summary](../amendments/mcp-readonly-pilot-contract/1674-answer-completeness.md#the-summary):**
  after the `status` bullet.
- **#1674 [Labels](../amendments/mcp-readonly-pilot-contract/1674-answer-completeness.md#labels):**
  after the "Incoming and outgoing calls" bullet.
- **#1700 [Completeness of a page](../amendments/mcp-readonly-pilot-contract/1700-call-list-paging.md#completeness-of-a-page):**
  after the `status` bullet.
- **#1802's amendment, to [#1738 What a probe reads](../amendments/mcp-readonly-pilot-contract/1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region):**
  after the `include!` bullet. It lands first ([owner ruling 7](#9-owner-rulings)).
- **#1795's amendment, to #1802's file:** after its rule for computed paths, for
  `unverifiedInclude`.
- **#1790's file:** "The marker", after its "Values" bullet, and "Payload", once #1790 has
  merged.
- **#1688:** none.

`python3 tools/amendments.py` checks the header, the back-links and the links when the file is
added.

### 6.3 Catalog and budgets

| Budget | Effect |
|---|---|
| Tool descriptions and default advertised envelopes | unchanged, so code-mode discovery is unchanged: `DISCOVERY_BYTES`, `EXPLORE_DISCOVERY_BYTES` and #1744's pins |
| Advertised Explore entry (≤ 3,072, ≤ 4,096 per #1744) | 0 |
| **Full Explore entry (≤ 12,288)** | **0, staying at 11,335.** Explore's full schema leaves native call rows and section `meta` open, as A′ keeps them. |
| `trellis_incoming_calls` full output schema | about +1,000 bytes: `textual` in its own `status` enum; closed `causes` and `gapCandidates`, with their enums and one-line descriptions; `cause` on `gaps`; `textual` in the marker on its row types. The closed enum change is scoped to this tool. |
| Outgoing calls, call graphs, `trellis_references` | unchanged; they don't advertise a status they can't return |
| Full `all` catalog | about +1,000, on top of #1790's +280, against 267,173 today: far under #1725's 507,904-byte headroom line |

**`toolVersion`:** provisionally **75**, one past #1790's 74. The supervisor assigns the merge
batch's value.

### 6.4 Ratification

- **Owner: ratified 2026-12-20.** That covers the new status, the `partial` label rule,
  the `unverifiedInclude` exception and the #1790 payload exception (section 9).
- **Supervisor: #1802's amendment,** which lands first. It holds the include-capable gaps and
  the direct leading `..` of 1.5 and 2.2. They are #1738 corrections in the sound-probe
  direction, and they are needed for `complete` too.

## 7. Tests

Unit tests go in `src/store/unmeasured.rs`: classification, signals, the include lookup and
the candidate budget. Published-fixture tests go in `src/mcp/projection/completeness_tests.rs`.

Each fixture asserts:

- `status`, `gapDocuments` and `causes`;
- `gaps` and `gapCandidates`, with path, line, cause and region;
- the note's status clause, and `coverageIncomplete`;
- the marker.

It does so for `trellis_incoming_calls`, and for an Explore `callers` section where the case
says so. Every Rust program in a negative case is one that stable rustc accepts.

### 7.1 Positive: `textual`

- **P1. The floor.** A cross-document user macro is invoked with a literal that doesn't spell
  the target (the `selected_ensure!` shape).
  - Result: `textual`, `causes:[{cause:"macroText",count:1}]`, `gaps:[]`, `gapCandidates:[]`.
  - The marker is `{scope:"nativeCalls", status:"textual", gapDocuments:1}`.
  - The same in an Explore `callers` section, in both detail modes.
- **P2. Literal candidates.** `relay!("open_store")` twice, on different lines, in one
  document: `textual`, with one `literal` row at the first line. The promise names documents.
  A decoded-escape variant gives the same row.
- **P3. No producer.** Every caller is listed `noTarget`, with no gap: `textual`, with
  `unprovenSites` equal to the row count.
- **P4. Left out, unproven.** A #1638-omitted caller with a stale binding: `textual`. The note
  names `includeElsewhere`.
- **P5. A direct leading `..`.** A direct `include!("../build/inputs.rs")` from
  `src/inputs_tests.rs`, where `build/inputs.rs` is captured and searched:
  - its text doesn't spell the target: no gap document for it, and `complete` if nothing else
    applies;
  - its text spells it: `included`, `textual`, and the call is listed from `build/inputs.rs`.
- **P6. A pinned last page** of a `textual` relation is `textual`, with the "Pinned" clause.
- **P7. Exactly at the budget.** Eight `literal` documents whose rows encode to exactly 2,048
  bytes give `textual`, with 8 rows.
- **P8. Unverified `OUT_DIR` include (owner ruling 10).** A direct
  `include!(concat!(env!("OUT_DIR"), "/piece.inc"))`, with nothing else in the document, gives:
  - `textual`, `causes` `unverifiedInclude:1`, and a `gaps` sample with that cause;
  - the note's "Unverified" clause, and the warning's "beyond this claim" form;
  - with Prime's output symlink to `src/piece`, the same result. The test asserts that no
    field says the output was generated or verified.

  Variants check that it never hides anything else:
  - the same document also spells the name in a user macro: `name`, `partial`, with the
    candidate kept (it swallows no candidate);
  - it also holds `invoke!(include)`: `include`, `partial`;
  - another document renames `include`: `partial`;
  - `"/../src/piece.inc"`, `"/./piece.inc"` or `"//piece.inc"` as the suffix, the shape inside
    a macro, `helper::concat!` or `helper::env!`, a shadowing `macro_rules! env`, or an
    escaped suffix: each is `include`;
  - the answer is never `complete`, with or without other gaps.

  **The mixed case** (Prime, `deaf3dae`). The same document also holds
  `let _ = helper::relay!("open_store");`. That gives:
  - `textual`, with a `literal` candidate at the `relay!` line;
  - `causes` shows `literal:1`, because `literal` wins the histogram;
  - `unverifiedIncludes` is 1, and `gaps` samples the include as `unverifiedInclude`;
  - the note's "Unverified" clause and the warning's "beyond this claim" form are present.

  A twin where two documents each hold the include, one of them also `literal`, gives
  `unverifiedIncludes:2`.

  **The mixed blocker control** (trellisbot, `8f2815f7`). Compare two documents:
  - **The mixed document** holds a qualifying `include!(concat!(env!("OUT_DIR"),
    "/piece.inc"))` and an unrelated unresolved computed include.
  - **The blocker-only document** holds only the computed include.

  Each alone gives `partial` and `causes` `include:1`, with the histogram and blocking rule
  unchanged. But `unverifiedIncludes` is 1 for the mixed document and 0 for the blocker-only
  one. The mixed answer's `gaps` holds both the `include` sample and an `unverifiedInclude`
  sample at the qualifying include, while they fit. Its note has no "Unverified" clause,
  because the answer is `partial`.

  **The C3 carve-out premise** (signal 2). A compiled control checks it. The included output
  holds `use helper::concat;`, or `pub use helper::relay as include;`, so that it would
  re-resolve the include's own path or argument. Prime confirmed that stable rustc rejects
  this with E0659. The test keeps the control. If a later rustc accepts it, the carve-out is
  dropped and the shape is `include` once #1788 lands.
- **P9. Not promised: built identifiers.** Each of these is `textual`, with `macroText` and the
  "Not seen" clause:
  - `concat_idents!(open_, store)()`;
  - `${concat(open_, store)}` in a local macro;
  - `paste! { [<open _store>]() }`.

### 7.2 Negative: `partial`

Each case asserts `partial`, the cause, and the candidate or gap place. The include-capable
cases also assert the answer is not `complete` when nothing else is a gap.

- **N1. Prime's six controls,** each compiled with stable rustc. Each is never `complete`.
  Each is `include`, except the plain `OUT_DIR` shape, which is P8:
  - `invoke!(include)` with `$m!(stringify!(piece))` (signal 4, plus signal 5 at the
    definition);
  - `pub use std::include as inc;` in a searched `facade.rs`, and
    `facade::inc!(stringify!(piece))` in a second searched document, with no literal and no
    `include` token in the gap (signal 6). The gap is sampled at the rename, in `facade.rs`;
  - `OUT_DIR` with `/../../../../../src/piece.inc` (signal 2);
  - the plain `include!(concat!(env!("OUT_DIR"), "/piece.inc"))`, with `piece.inc` an output
    symlink to `src/piece`. It is `unverifiedInclude` (P8): never `complete`, and never
    reported as verified output;
  - a macro emitting `mod outer { mod hidden; }`, with both `src/outer/hidden.rs` and
    `src/hidden.rs` captured (signal 7);
  - a macro in `src/defs/relay.rs` with `include!("../piece.inc")`, invoked from `src/main.rs`
    (signal 1).

  Each is also run through #1684's reference probe, which must count it as a gap.
- **N2. The other signals.** Each gives `include`:
  - `use std::include as inc; inc!("piece.inc")` in one document (signal 6);
  - an include rename in a document that the answer doesn't search (outside an Explore source
    filter): still `include`, sampled at the rename;
  - a selected Rust document admitted without its text, outside the searched scope: `unread`;
  - `pub use std::include;` with `facade::include!("piece.inc")` (signal 4, a macro named
    `include` that isn't the proved built-in);
  - a direct `include!("../build/inputs.rs")` whose target is captured but not searched by the
    answer (2.2);
  - `$a ! $c` with `m!(include, ("piece.inc"))` (#1788 N4);
  - a forwarder `macro_rules! fwd { ($s:literal) => { include!($s) } }` in a searched document,
    with an invocation in another document (#1788 N1, N2, N3, N14, N15, N17–N19 and N21, each
    with its forwarder searched);
  - `load!(mod, hidden)` and `($n:ident) => { mod $n; }` (#1788 N20, N22);
  - a direct `include!` of an uncaptured `.inc`;
  - `link/../piece.rs`, a `..` that isn't leading;
  - `concat!(env!("CARGO_MANIFEST_DIR"), "/x.rs")`;
  - a five-edge chain;
  - more than 64 missing targets;
  - a followed direct include whose target has an unfollowed include (propagation).
- **N3. Identifiers and bodies.** Each gives `name`, with a candidate:
  - `relay! { open_store }`, at the invocation, region `macro` (#1762's
    `user_macros_could_hold_a_site_whatever_their_arguments`);
  - `relay! { 1 }` with `open_store() + $x` in a searched definition, at the definition,
    region `macroRules`;
  - `expired!("source", store.open_store(…))`, at the invocation.
- **N4. Renames and spellings.**
  - `relay! { use crate::store::open_store as open; }` gives `alias`.
  - A shadowed `format!` that consumes `open_store = 1` gives `name`.
  - `r#r` before an escaped literal, followed by the name, gives `name`.
  - A Kelvin-sign spelling, and a non-ASCII spelling, give `name`.
- **N5. Unread, and whole-document gaps.**
  - An oversized searched document gives `unread`.
  - A parser-recovery document that spells the name only in a comment gives `name`, region
    `document`.
- **N6. Pages.**
  - A truncated page is `partial`.
  - Page 2 without `expectedBasis` is `partial`, and its warning is the "this page does not
    cover the whole relation" form.
  - A `segment:"producer"` page is `partial` at offset 0, and as a pinned last page.
- **N7. Candidate bounds.** Each makes the answer `partial`, with `literal` documents turned
  into `bounds` and sampled in `gaps` while samples fit:
  - nine `literal` documents: 8 rows, then `bounds:1`;
  - eight `literal` documents whose rows encode one byte past 2,048: 7 rows, then `bounds:1`;
  - Prime's eight 1,510-byte control-character paths: no row, and every `literal` document
    `bounds`.
- **N7a. Summary bounds**, each fully encoded:
  - **Gap samples.** Prime's case: three short samples replaced by three long, escape-heavy
    blocking paths, with the retained rows unchanged. `gaps` stays within 1,024 bytes, and a
    sample that doesn't fit is left out while its document stays counted.
  - **The whole summary.** Every count at 16 digits, every cause present, the longest note,
    and `gaps` and `gapCandidates` at their caps: the summary encodes within 4,608 bytes.
  - **The note.** Its longest combination of clauses encodes within 640 bytes.
  - **The warning.** Each `coverageIncomplete` copy encodes within 256 bytes, and holds no
    path and no name.
  - **The payload.** For callers, in a standalone answer and in an Explore section, in both
    detail modes, with the same retained rows and hints: the response is at most 5,120 bytes
    larger than its pre-#1740 shape, for each incoming-calls header.
- **N8. Response caps.** The summary always carries its bounded new fields.
  - Standalone (65,536-byte cap), and Explore at the 24,576-byte page target and the
    49,152-byte full-detail frame: a fixture where the summary, warning and note fit only
    without the first row takes the existing lone-row path, or the typed `response_too_large`
    refusal. A page never advances without a row.
  - A zero-row terminal page carries the summary.
  - Paging from `nextOffset` across a candidate-bearing relation neither repeats nor skips a
    row.
- **N9. Surfaces that never report `textual`,** on the same fixtures: outgoing calls, Explore
  `callees`, both call-graph directions, `trellis_references`, Explore `references` and
  observed users. Their schemas don't list it.

### 7.3 Rewritten tests

- **#1762 fixtures** in `completeness_tests.rs` keep `gapDocuments` and their first place.
  - Those that relied only on a kept literal that doesn't spell the target now assert
    `textual` with `macroText`. That covers `helper::json!` and `helper::params!` without a
    searched forwarder, and the rebinding fixtures (`mod serde_json`, `use helper as
    serde_json`, `mod std`, the mixed-root `use`, the unfinished `use` past 4 KiB).
  - Those with a searched forwarder assert `include`.
  - Each gets a twin with the target spelled in the literal (`literal`) or in code (`name`).
- **#1788's 7.4 no-credit control** asserts that the calls answer isn't `complete`, with its
  cause, instead of `status:"partial"`.
- **`gaps` samples.** Tests that pinned `gaps` to the first gap documents of any kind follow
  the new rule. They pinned a dropped invariant.
- **#1790's fixed-retained-payload test** bounds the incoming-calls header by 5,120 bytes
  (3.3), and keeps every other header's bound.

### 7.4 Monotonicity

A unit test over the classifier's inputs checks three things:

- `complete` never coincides with any blocking cause;
- removing a gap document never moves an answer from `textual` to `partial`;
- every include-capable signal is a gap document for both statuses, whatever the old matching
  rule gives.

## 8. Expected effect

The issue estimates about 0.3–0.7M tokens per benchmark run. This design ships calls first.
The owner's question 10 ruling decides the benchmark corpus.

**The benchmark corpus.** Under the ruling, each kind of floor document resolves as follows:

- **The `OUT_DIR` fixture.** It is one direct `include!(concat!(env!("OUT_DIR"),
  "/generated.rs"))`, then plain code. The analysis's floor for the six single-target calls
  answers included it. It is now `unverifiedInclude`: a gap for `complete`, but not a blocker
  for `textual`. Once #1788 lands, that needs the C3 carve-out of signal 2.
- **The two `..` test documents.** Their direct `include!("../build/….rs")` targets are
  captured and searched, so with #1802's direct leading `..` they are followed. Their text
  spells none of the five targets.
  - **The catch.** Both includes are in item position. Once #1788 lands, its C3 makes each
    document binding-open because of its own include, so the include itself isn't proved, and
    its literal is kept as code.
  - **What that needs.** The same C3 carve-out as the `OUT_DIR` shape: an item-level direct
    include doesn't count against its own identity. Prime's E0659 finding covers the
    include's own path and arguments. That is not yet designed for followed
    includes, whose text can bind names for the rest of the document (#1788 N21). It goes with
    #1795's build and its review.
  - **Without it,** after #1788 these two documents are `include` blockers, and the corpus's
    calls answers stay `partial`.
- **`build.rs`.** Its includes are followed.
- **The rest of the floor** is user or unlisted macros whose literals don't spell the target,
  so it is `macroText`.
- **Nothing else blocks.** The corpus has no include rename, no `$m!`, no `include` word passed
  to a user macro, and no macro-emitted `mod`.

So five of the six single-target calls answers become `textual`, with no candidates and one
`unverifiedInclude` sample. The sixth stays `partial`, with its one in-gap code spelling as a
candidate.

- **Calls, direct:** about **0.2M per run**. That is the verification greps that found nothing
  new after those five answers: 20 calls, about 198k tokens.
- **Calls, upper bound:** about **0.4–0.6M**, if agents stop after `textual` as they stopped
  after `complete`. In the 12-17 run, follow-up after `complete` answers was 22 calls and about
  0.21M. The follow-up in the five answers' windows was about 0.58M, part of it greps that
  found rows the agent hadn't fetched yet.
- **What it rests on:** #1790's marker, so agents see the status; #1802 landing first, for
  the direct leading `..`; and, after #1788, the C3 carve-out for both the `OUT_DIR` shape and
  the followed item-level includes.

**This repository today** also has the fixture whose macro emits `mod inner;` (#1788 C4,
signal 7). That is `include` and blocks, so every incoming-calls answer whose scope searches
that fixture stays `partial` here. Recovering it needs a proof of the effective module
directory, which is left for a later design.

**On other checkouts.** A checkout without build-script includes or macro-loaded modules gets
`textual` wherever its gaps don't spell the name. Its benefit follows the analysis's pattern.

**References.** No change until a reference `textual` is separately defined (section 4). The
two 693-document answers had about 81k tokens of verification greps that found nothing new.

**What it does not move.** Context reads for attributes Trellis doesn't return, and greps that
stand in for paging (about 0.84M found only unfetched rows).

**What the corrected gap test costs `complete`.** It can only add gap documents. On this
repository it adds:

- every document with an `include!` inside a macro;
- the `OUT_DIR` fixture, which today is already a gap by its computed path;
- the C4 fixture.

The build measures this.

**Re-measure.** The build reports, on this repository with the real binary:

- the incoming-calls status distribution;
- the `causes` histogram for a sample of targets;
- how many documents the corrected gap test adds for `complete`.

## 9. Owner rulings

The owner ruled on 2026-12-20: ratify `textual` with question 10, and accept every other
recommended answer.

1. **`textual` is ratified** for incoming-calls completeness, with:
   - the promise in [1.1](#11-the-promise), scoped to the selected captured documents at the
     basis, naming matched documents with one sample each;
   - the causes in [1.5](#15-what-each-gap-document-holds);
   - the list in [1.7](#17-not-promised).
2. **A code spelling in a gap is `partial`,** with a candidate. `textual` means "Trellis
   believes the rows are all the sites, as far as the captured text shows".
3. **The `partial` label stays `true` on a `textual` answer.** The rule is
   `status != "complete"`.
4. **No aliases in the name set for calls** in 0.3. They are revisited with lifting the
   `aliases` limit.
5. **No references in 0.3.** A reference `textual` waits for #1789's fallback probe, and then
   gets its own ratified promise. This note sets no narrower alias, N(M)-opening or witness
   rule.
6. **The residual risk** of [1.7](#17-not-promised) is accepted only under the promise about
   the pinned, selected, captured documents. It is not a stop signal for a repository-wide or
   live grep. An observed include or module of unknown source always blocks, except the
   `unverifiedInclude` shape of question 10.
7. **#1802 lands first.** It holds the #1738 corrections, under supervisor ratification:
   - the include-capable gaps of [1.5](#15-what-each-gap-document-holds), with the
     revision-wide include rename and every `OUT_DIR` include as a gap for `complete`;
   - the direct leading `..` of [2.2](#22-companion-leading--in-a-direct-include), for a
     captured, searched target.
8. **No call graphs in 0.3.**
9. **The #1790 payload exception is accepted.** For the same retained rows and hints, a
   response may exceed its pre-#1740 shape by at most **5,120 bytes for each incoming-calls
   header**: the summary of at most 4,608 encoded bytes, and two warning objects of at most
   256 each ([3.2](#32-bounds)).
10. **The unverified `OUT_DIR` exception is ratified, under Prime's conditions**
    (issuecomment-7888108837). A direct, proved-built-in
    `include!(concat!(env!("OUT_DIR"), "/…"))` with a plain descending, unescaped suffix is
    `unverifiedInclude` ([1.5](#15-what-each-gap-document-holds), signal 2):
    - **For `complete`** it stays an all-name gap.
    - **For `textual`** it doesn't block. It is exposed as an unverified include beyond the
      textual claim, never as proof that the output was generated.
    - **Its destination** is searched normally if it is among the selected captured documents.
      Other bytes are outside the promise.
    - **It hides nothing.** It blanks no spelling the ordinary scan keeps, it takes the place of
      no other blocker, and it supports no repository-wide or expanded-call absence claim.

    The fail-closed rule remains the stronger guarantee, and a later proof of the output
    directory's contents could replace the exception.
