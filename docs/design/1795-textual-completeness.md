# Design note: a `textual` completeness status with in-gap candidates (#1795)

**Status:** Proposed, for design review before any code (owner rule, 2026-12-19: soundness
work gets a reviewed design note first). It adds a public status value, so it needs **owner
ratification**. The proposed amendment text is in [section 6](#6-contract); it is written into
`docs/amendments/` with the build. [Section 9](#9-owner-questions) lists what needs a ruling.

**This revision answers Prime's HOLD at `9481c2ee`.** Where there was a choice, it takes the
simplest sound rule, which is to fall back to `partial`, over new machinery:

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
  - an `OUT_DIR` path with anything but a plain descending suffix.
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
   - `literal`, `included`, `generated` and `macroText` don't.
6. **A conservative correction to the existing gap test.** Include-capable signals that
   today's probe misses become gap signals for `complete` and `textual` alike: the word
   `include` passed to a user macro, `$m!`, any macro-emitted `mod`, any `include!` inside a
   macro, and a non-plain `OUT_DIR` path ([1.5](#15-what-each-gap-document-holds)).
7. **A literal in a user macro that spells the name is a candidate, not a blocker.** A
   literal that doesn't spell it is `macroText`, which isn't promised.
8. **A code spelling in a gap keeps `partial`.** It is still named as a candidate. This is
   the issue's rule; the alternative is [owner question 2](#9-owner-questions).
9. **References stay `partial` until #1789's fallback probe is built.** A reference
   `textual` then needs its own, separately ratified promise ([section 4](#4-references)).
10. **Candidates are charged against a 2,048-byte budget.** A `literal` document that doesn't
    fit is `bounds`, so the answer is `partial` ([3.2](#32-bounds)).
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

A `segment:"producer"` page is `partial` even at offset 0, because it doesn't read the native
scan (#1690).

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
- a backslash, in Java, JavaScript and TypeScript;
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
  limit is lifted, which is a relation change ([owner question 4](#9-owner-questions)).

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

| Cause | The document's unmeasured source holds | Status effect | Named in |
|---|---|---|---|
| `unread` | everything: it was admitted without its text (#576) | `partial` | `gaps` |
| `include` | an include-capable signal (below) | `partial` | `gaps` |
| `alias` | N in code, followed by `as` | `partial` | `gapCandidates` |
| `name` | N in code | `partial` | `gapCandidates` |
| `bounds` | N only in kept literals, but its candidate row didn't fit ([3.2](#32-bounds)) | `partial` | `gaps` |
| `literal` | N only inside literals that a user macro keeps | none | `gapCandidates` |
| `included` | a direct `include!` of a searched document whose own text spells N ([2.2](#22-companion-leading--in-a-direct-include)). The occurrence is searched in that document. | none | — |
| `generated` | a direct `include!(concat!(env!("OUT_DIR"), "/a/b.rs"))`: build-script output whose suffix only descends | none; not promised | — |
| `macroText` | none of the above. Only literals a user macro keeps, or a poisoned document's literals, none spelling N. | none; not promised | — |

**Include-capable signals.** A gap region holding any of these could bring in text Trellis
did not read. It is a gap document for every name and reference probe, so `complete` sees it
too, and its cause is `include`.

1. **A built-in `include!` that isn't direct.** Direct means written in the document itself,
   not inside a `macro_rules!` body or any macro's token tree. Rust resolves a macro-relative
   include from the *invocation*: Prime compiled a definition in `src/defs/relay.rs` with
   `include!("../piece.inc")` that, invoked from `src/main.rs`, reads `piece.inc` at the
   checkout root.
2. **A direct `include!` that the lookup doesn't follow:**
   - a computed path, other than the exact `generated` shape;
   - a path outside the checkout or not captured;
   - a `..` that [2.2](#22-companion-leading--in-a-direct-include) doesn't admit;
   - a spent include budget.

   Prime compiled `include!(concat!(env!("OUT_DIR"), "/../../../../../src/piece.inc"))`
   reading checkout source. So an `OUT_DIR` path with any `..` or `.` segment, or any other
   argument shape, is `include`.
3. **A direct `include!` that is followed, but whose target text carries any signal on this
   list** (an unread, unfollowed or unsought target), at any depth. The include summary
   propagates them.
4. **The word `include` in code inside a user macro's token tree or a `macro_rules!` body.**
   Prime compiled `macro_rules! invoke { ($m:ident) => { $m!(stringify!(piece)) }; }` with
   `invoke!(include)`. It loads an uncaptured file, though neither region holds the target or a
   literal. The word inside a proved list macro's tokens is an expression, not a macro name,
   and isn't a signal.
5. **A metavariable in macro-name position (`$m!`) in a `macro_rules!` body.** It can invoke
   `include!`, `stringify!` or any other macro with tokens it is given.
6. **A `use` in the document that imports `include` under another name**
   (`use std::include as inc;`). The document's kept literals and user-macro invocations are
   then `include`, not `macroText`. #1738's identity scan already reads every `use` tree.
7. **Any `mod` token in a macro's tokens or a `macro_rules!` body.** This is #1788's C4,
   all-name fallback, kept as is.
   - Prime compiled a macro emitting `mod outer { mod hidden; }`, which loads
     `src/outer/hidden.rs` even when `src/hidden.rs` exists.
   - So no module file is assumed from a plausible path. A later design could prove the
     effective module directory.

**Signals 1, 4, 5 and 6 correct today's gap test.** #1674's probe and #1738's include rule
count name matches, kept strings and include records. They follow a plain-literal `include!`
inside a macro body from the *defining* document, and they ignore a bare `include` token. So
Prime's controls can be `complete` today. Under this note they are gap documents for
`complete` and `textual` alike, and the amendment states the correction to #1738.

**One pass, no fast path.** The classifier runs over every opaque region of every searched
partial or failed document, the same set #1674 reads. Status is decided after it. A zero
gap count from the old matching rule is never taken as proof that no signal is present.

**The cost.** `DocumentRegions::first` already walks the masks and include summaries. The
classifier walks them once and keeps, per document:

- the earliest `name` or `alias` occurrence;
- the earliest `literal` occurrence;
- the strongest include class.

Three scanner records grow:

- `Scan` records each kept literal's range and the signals above.
- `Spelled` splits its `any` into `include` and `keptLiteral`, and its words into code and
  literal words.
- The identity scan records signal 6.

The include walk, its bounds and its deadline checks are unchanged.

### 1.6 The status rule

`complete` keeps #1674's and #1700's rule: `truncated` is false, the counts cover the whole
relation, `unprovenSites` is 0 and `gapDocuments` is 0. Under the corrected gap test,
`gapDocuments` also counts documents that hold an include-capable signal.

Otherwise, `textual` holds exactly when all of these hold:

- `truncated` is false;
- the counts cover the whole relation:
  - the page starts at offset 0 and is not a `segment:"producer"` page;
  - or it is a pinned last page (#1700);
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
- **Build-script output** under `OUT_DIR`, in the exact descending shape (`generated`).
- **Output of macros defined outside the searched documents.** That covers a dependency's
  macros, procedural macros (`procMacros`), and checkout macros that an Explore source filter
  or another scope leaves out. Through such a macro, a literal can bring in a file Trellis
  never captured. A repository-wide grep could match that file; the promise is about the
  selected captured text. This is [owner question 6](#9-owner-questions).
- **Renames and re-exports routed through another document**, such as a `pub use std::include
  as inc` used elsewhere.
- **Calls through renames, re-exports, function values, dynamic dispatch and implicit calls.**
  These are the existing `limits`.

An include or module that Trellis observes in the searched text, with a source it can't
prove, is never on this list. It is `include`, and it blocks.

### 1.8 How the issue's partial causes map

| The issue's cause | Here |
|---|---|
| A gap spells the target | `name`, `partial`, named as a candidate |
| A gap spells an alias | An `as` rename in a gap is `alias`. A resolved alias elsewhere is the `aliases` limit (1.3). |
| An alias or glob of the target in a gap | A glob doesn't rename, so for calls it changes nothing. For references, see section 4. |
| An `include!` that couldn't be followed | `include`, and also the wider set of include-capable signals in 1.5 |
| A proc-macro attribute in scope | **Not a cause.** It is the `procMacros` limit, as for `complete`. Its arguments are gap text and are probed. A checkout proc macro's own source is probed when it is searched. |
| Paging, size and deadline bounds | `truncated`, an unpinned later page or a producer page: `partial`, with today's note. Candidates that don't fit: `bounds`. A deadline fails with the retryable `deadline_exceeded`, never with an answer. |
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
  language.

Then it is looked up as a descending path is.

**Anything else stays a gap.**

- an include inside a macro, where the anchor is the invocation (Prime's control);
- a `..` that isn't leading (`link/../piece.rs`, #1762's symlink fixture);
- a computed path.

**Checked against Prime's four controls.** None is admitted:

| Control | Why it isn't admitted |
|---|---|
| `invoke!(include)` | Not an `include!` literal; it is signal 4 |
| `OUT_DIR` with `/../…` | A computed path; signal 2 |
| A nested macro-emitted `mod` | Not an include; signal 7 |
| A macro-relative `include!("../piece.inc")` | Not direct; signal 1 |

**What `included` means.** A followed direct include whose target is a searched document
accounts for that target's **text**. The occurrence is searched there, and is a row, a
candidate or a cause of that document. It doesn't claim that the target's own measurement
equals the included occurrence's owner, role or count; #1738 says expressly that it may
differ. So `included` is non-blocking for `textual` only. For `complete` it stays a gap
document, as #1738 has it.

**Why it matters.** This repository, and the benchmark's older revision of it, has two test
documents that directly `include!("../build/….rs")`. Without this rule, both are `include` in
every incoming-calls scope, and every calls answer there is `partial`.

**Scope.** The rule is sound for `complete`, for every probe that follows includes. The
supervisor can ratify it as a #1738 precision fix, the route #1738 took, and it can land on its
own first ([owner question 7](#9-owner-questions)).

## 3. Candidate rows

### 3.1 Shape

The incoming-calls completeness summary (`data.completeness`, and Explore's
`meta.native.incoming.completeness`):

```
completeness:{status:"complete"|"textual"|"partial", truncated:boolean, boundSites:UInt,
  unprovenSites:UInt, gapDocuments:UInt,
  gaps:[{path:Path,line:UInt,cause:"unread"|"include"|"bounds"}] (at most 3),
  causes:[{cause:Cause,count:UInt}],
  gapCandidates:[{path:Path,line:UInt,cause:"name"|"alias"|"literal",
    region:"macro"|"attribute"|"macroRules"|"format"|"include"|"document",
    unverified:true}] (at most 8, at most 2,048 encoded bytes),
  limits:[code], note:Text}
```

**`causes`** counts the gap documents by cause, most documents first, then by code. The counts
sum to `gapDocuments`.

**`gaps`** samples the blocking documents that have no candidate row (`unread`, `include`,
`bounds`): the first 3 in path order, each at its first place. It is empty on a `textual` or
`complete` answer.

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

The candidate list is filled in path order, one row per candidate document. A document's row
is added only while both of these hold:

- the list holds fewer than **8** rows;
- the list's encoded compact-JSON bytes, the row included, stay within **2,048**
  (`CANDIDATE_BYTES`). JSON escapes in a path count, so a path of control characters uses its
  escaped length.

A document whose row isn't added:

- **a `literal` document becomes `bounds`.** It is sampled in `gaps`, and the answer is
  `partial`;
- **a `name` or `alias` document keeps its cause** and is counted. The answer is already
  `partial`.

So `textual` never depends on a candidate the answer didn't show. Prime's 72,691-byte case
(eight legal 1,510-byte escaped paths) gives one row at most: none if the first row alone
exceeds the budget, with every `literal` document `bounds`.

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

The fields this note adds are bounded at:

| Part | Worst bytes |
|---|---:|
| `gapCandidates`, its key included | 2,048 + 18 |
| `causes`: 9 codes, 16-digit counts | about 430 |
| `cause` on each of the 3 `gaps` samples | 3 × 21 |
| The status clause of the note, against today's | at most +120 |

**Against #1790's fixed-retained-payload rule.** #1790's acceptance compares a response with
its pre-#1740 shape for the same retained rows and hints. Under it, every completeness header
must be no larger. #1795 adds fields to the incoming header, so it **supersedes that rule for
the incoming-calls header only**. The header may exceed the #1790 bound by at most the sum of
the table above, about 2.7 KB.

- A `textual` answer without candidates is, on representative values, the same size as today's
  `partial` answer.
- The marker is unchanged.
- Every other header keeps #1790's bound.

This is [owner question 9](#9-owner-questions). The alternative is to put the candidates behind
an option.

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

The summary is mandatory and never trimmed to make a row fit. Its new parts are bounded (3.3),
so the existing lone-row rules decide the edge cases:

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

**The note**, after #1790 drops the fixed limits sentence. The clauses come in this order;
those that don't apply are left out.

| Clause | When | Text (example) |
|---|---|---|
| Cut | `truncated`, an unpinned later page, or a producer page | today's #1700 and #1690 text |
| Pinned | a pinned last page | "Counts cover the whole relation at the pinned basis; earlier pages hold the other rows." |
| Unproven | `unprovenSites` > 0 | today's text. When #1638 left out unproven callers, add: "N more name matches pointing elsewhere are unproven; `includeElsewhere:true` lists them." |
| Status | `textual`, no candidates | "In the 812 searched documents at this basis, no unmeasured code spells `open_store`." |
| | `textual`, `literal` candidates | "In the 812 searched documents at this basis, `open_store` appears in unmeasured source only in 2 documents' macro strings (gapCandidates)." |
| | `partial`, candidates | "Unmeasured code spells `open_store` in 2 documents (gapCandidates)." |
| | `partial`, `include` | "1 document brings in text Trellis could not read (see gaps)." |
| | `partial`, `unread` | "1 searched document was not read (see gaps)." |
| | `partial`, `bounds` | "3 more documents with macro strings that spell `open_store` did not fit (see gaps)." |
| | `complete` | today's text |
| Unseen | `macroText` or `generated` > 0 | "Not seen: names that macros in 26 documents could build, and build output from 1 `include!`." |

The searched-document count is the answer's own scope count. Every number and name in a
clause comes from the summary. A typical `textual` note is about 150 bytes, for example:

> In the 812 searched documents at this basis, no unmeasured code spells `open_store`. Not
> seen: names that macros in 26 documents could build.

**`limits`** are unchanged and fixed per relation: `aliases`, `functionValues`, `reExports`,
`dynamicDispatch`, `implicitCalls` and `procMacros`. What a `textual` answer adds to what isn't
promised (`macroText`, `generated`) is carried by `causes` codes with counts.

**Labels.**

- **`coverageIncomplete`** is present exactly when `gapDocuments > 0` (#1674). Its message
  follows the answer:

  | Answer | Message |
  |---|---|
  | `textual` | "Unmeasured source in 26 searched documents; none spells `open_store` in code." |
  | `partial`, with a blocking place | today's form, at the first sampled place or candidate: "… could hold a site of this answer; first at `path:line` (`cause`)" |
  | `partial`, with no blocking place: only non-blocking gap documents, on a page that doesn't cover the relation | "Unmeasured source in 26 searched documents; none spells `open_store` in code; this page does not cover the whole relation (see note)." |

  A `bounds` document is always sampled in `gaps`, so candidate overflow always has a place.
- **The envelope's and the section's `partial` stays `true` on a `textual` answer.** The rule
  becomes `status != "complete"`. The catalog says "`partial:true` is no proof of absence",
  and a `textual` answer is no proof of absence either.

## 6. Contract

### 6.1 Proposed amendment

File: `docs/amendments/mcp-readonly-pilot-contract/1795-textual-completeness.md`.

> # Amendment (#1795): a `textual` status for incoming calls, and include-capable gaps
>
> - **Issue:** [#1795](https://github.com/SquashMerge/trellis/issues/1795)
> - **Owner ruling:** *(to record)* the owner ratifies `textual` as a public completeness status,
>   with the answers to the design note's owner questions
> - **Date:** *(the ruling's date)*
> - **Ratification:** proposed, for owner ratification: it adds a status value, changes the
>   `partial` label rule and supersedes #1790's payload bound for one header
> - **Amends:** [#1674 the summary](1674-answer-completeness.md#the-summary),
>   [#1674 labels](1674-answer-completeness.md#labels),
>   [#1700 completeness of a page](1700-call-list-paging.md#completeness-of-a-page),
>   [#1738 opaque Rust regions](1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region),
>   #1790's marker and payload *(its file, once merged)*
>
> `toolVersion` is **75** (previously 74, #1790), the merge batch's value.
>
> **Include-capable gaps (every name and reference probe).** An opaque Rust region could hold
> any name, for `complete` and every other status, when it holds any of:
>
> - a built-in `include!` inside a `macro_rules!` body or any macro's token tree;
> - a direct `include!` the lookup doesn't follow, including any computed path other than
>   `concat!(env!("OUT_DIR"), "/…")` with a plain descending suffix;
> - a followed include whose target carries such a signal;
> - the word `include` in code inside a user macro's tokens or a `macro_rules!` body;
> - a metavariable in macro-name position in a `macro_rules!` body;
> - any `mod` token in a macro's tokens or body.
>
> A document that imports `include` under another name holds any name wherever it keeps a
> literal or invokes a user macro. This corrects #1738, which followed a plain-literal
> `include!` in a macro body from the defining document and ignored the other signals.
>
> **Direct leading `..`.** A direct `include!` (not inside any macro) whose one plain literal
> starts with `../` segments is followed, no higher than the checkout root, when the rest only
> descends to a captured, read document of the same revision, source set and language. Any
> other `..` is a gap.
>
> **The status.** The completeness of `trellis_incoming_calls`, and of Explore's declaration
> `callers` sections, adds `textual`. It means: every name-matched site in measured source is
> listed, or counted as left out with a way to list it; and a token search for the declared
> name over the searched documents' captured text at the basis, outside comments and the
> literals #1738 and #1788 skip, finds no occurrence in unmeasured source outside the
> documents that `gapCandidates` names. The promise is about that captured text, not about
> other files. Other answers keep `complete` and `partial`.
>
> **Causes.** Each gap document has one cause, the first that applies:
>
> 1. `unread`;
> 2. `include`;
> 3. `alias`;
> 4. `name`;
> 5. `bounds`: a `literal` document whose candidate row did not fit;
> 6. `literal`;
> 7. `included`: a direct include of a searched document whose own text spells the name;
>    the text, not the measurement, is accounted for there;
> 8. `generated`: a direct `include!(concat!(env!("OUT_DIR"), "/…"))` with a plain
>    descending suffix;
> 9. `macroText`.
>
> **Status rule.** `complete` is unchanged, over the corrected gap test. Otherwise the answer
> is `textual` when:
>
> - it is not truncated;
> - it covers the whole relation: offset 0 and not a producer page, or a pinned last page
>   (#1700);
> - no document is `unread`, `include`, `alias`, `name` or `bounds`.
>
> Otherwise it is `partial`. `textual` has the same `limits` as `complete`.
>
> **Summary.**
>
> - `gaps` samples at most 3 `unread`, `include` or `bounds` documents, each with its
>   `cause`.
> - `gapCandidates` names each `name`, `alias` and `literal` document once, at its first
>   occurrence, in path order, as `{path, line, cause, region, unverified:true}`. It holds at
>   most 8 rows and 2,048 encoded bytes.
> - `causes` counts every document, and the counts sum to `gapDocuments`.
> - The note names the searched-document count and the basis.
>
> **Labels.** The envelope's and the section's `partial` is `status != "complete"`.
> `coverageIncomplete` keeps its rule, with the messages of the design note's section 5.
>
> **Marker and payload.** #1790's `list.status` may be `textual` on incoming-call rows only.
> The incoming-calls header may exceed #1790's fixed-retained-payload bound by the new fields'
> bounded size; every other header keeps that bound.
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
- **#1738 [What a probe reads](../amendments/mcp-readonly-pilot-contract/1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region):**
  after the `include!` bullet, for the include-capable gaps and the direct leading `..`. If
  those land first on their own ([owner question 7](#9-owner-questions)), they carry their own
  amendment, and this one drops them.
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

- **Owner:** the new status, the `partial` label rule and the #1790 payload exception, with the
  questions in section 9.
- **Supervisor:** the include-capable gaps and the direct leading `..` of 1.5 and 2.2, if they
  land on their own first. They are #1738 corrections in the sound-probe direction, and they
  are needed for `complete` too.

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
- **P3. Build output.** A direct `include!(concat!(env!("OUT_DIR"), "/generated.rs"))`:
  `textual`, `generated:1`.
- **P4. No producer.** Every caller is listed `noTarget`, with no gap: `textual`, with
  `unprovenSites` equal to the row count.
- **P5. Left out, unproven.** A #1638-omitted caller with a stale binding: `textual`. The note
  names `includeElsewhere`.
- **P6. A direct leading `..`.** A direct `include!("../build/inputs.rs")` from
  `src/inputs_tests.rs`, where `build/inputs.rs` is captured and searched:
  - its text doesn't spell the target: no gap document for it, and `complete` if nothing else
    applies;
  - its text spells it: `included`, `textual`, and the call is listed from `build/inputs.rs`.
- **P7. A pinned last page** of a `textual` relation is `textual`, with the "Pinned" clause.
- **P8. Exactly at the budget.** Eight `literal` documents whose rows encode to exactly 2,048
  bytes give `textual`, with 8 rows.
- **P9. Not promised: built identifiers.** Each of these is `textual`, with `macroText` and the
  "Not seen" clause:
  - `concat_idents!(open_, store)()`;
  - `${concat(open_, store)}` in a local macro;
  - `paste! { [<open _store>]() }`.

### 7.2 Negative: `partial`

Each case asserts `partial`, the cause, and the candidate or gap place. The include-capable
cases also assert the answer is not `complete` when nothing else is a gap.

- **N1. Prime's four controls,** each compiled with stable rustc. Each is `include`, and not
  `complete`:
  - `invoke!(include)` with `$m!(stringify!(piece))` (signal 4, plus signal 5 at the
    definition);
  - `OUT_DIR` with `/../../../../../src/piece.inc` (signal 2);
  - a macro emitting `mod outer { mod hidden; }`, with both `src/outer/hidden.rs` and
    `src/hidden.rs` captured (signal 7);
  - a macro in `src/defs/relay.rs` with `include!("../piece.inc")`, invoked from `src/main.rs`
    (signal 1).

  Each is also run through #1684's reference probe, which must count it as a gap.
- **N2. The other signals.** Each gives `include`:
  - `use std::include as inc; inc!("piece.inc")` (signal 6);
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
  - A `segment:"producer"` page at offset 0 is `partial`.
- **N7. Byte and count bounds.** Each makes the answer `partial`, with `literal` documents
  turned into `bounds` and sampled in `gaps`:
  - nine `literal` documents: 8 rows, then `bounds:1`;
  - eight `literal` documents whose rows encode one byte past 2,048: 7 rows, then `bounds:1`;
  - Prime's eight 1,510-byte control-character paths: 0 or 1 rows, the rest `bounds`, and an
    encoded `gapCandidates` of at most 2,066 bytes.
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
- **#1790's fixed-retained-payload test** excludes the incoming-calls header's new fields, by
  the bounded amount of 3.3, and keeps every other header's bound.

### 7.4 Monotonicity

A unit test over the classifier's inputs checks three things:

- `complete` never coincides with any blocking cause;
- removing a gap document never moves an answer from `textual` to `partial`;
- every include-capable signal is a gap document for both statuses, whatever the old matching
  rule gives.

## 8. Expected effect

The issue estimates about 0.3–0.7M tokens per benchmark run. This design ships calls first.

**What the estimate rests on:**

1. **Agents see the status.** #1790's marker carries it on the first row. The direct saving
   below counts only answers whose status the agent saw.
2. **The floor is `macroText`, and the corpus has no include-capable signal outside the
   accepted shapes.** On the benchmark's six single-target calls answers, the analysis
   reconstructed 25 of the 27 floor documents.
   - Those without an `include!` hold user or unlisted macros whose literals don't spell the
     target, so they are `macroText`.
   - The corpus's `include!`s are all direct: one document's are followed, one is the exact
     `OUT_DIR` shape, and two use a leading `..`. That last pair needs
     [2.2](#22-companion-leading--in-a-direct-include).
   - The corpus has no `$m!`, no macro-emitted `mod`, and no `include` word passed to a user
     macro.

   **Without 2.2, every calls answer there stays `partial`.**
3. **Five of the six targets have no in-gap spelling,** so they become `textual` with no
   candidates. The sixth stays `partial` with one candidate.

**Calls, in 0.3.**

- **Direct:** about **0.2M per run**. That is the verification greps that found nothing new
  after the five flipped answers: 20 calls, about 198k tokens.
- **Upper bound:** about **0.4–0.6M**, if agents stop after `textual` as they stopped after
  `complete`. In the 12-17 run, the follow-up after `complete` answers was 22 calls and about
  0.21M. The follow-up in the five answers' windows was about 0.58M, part of it greps that found
  rows the agent hadn't fetched yet.

**This repository today differs from the benchmark corpus.** It holds a fixture document whose
macro emits `mod inner;` (#1788 C4). Under the simplest sound rule that is `include`, so every
incoming-calls answer whose scope searches that fixture is `partial` here. Recovering it needs a
proof of the effective module directory, which is left for a later design.

**References.** No change until a reference `textual` is separately defined (section 4). The
two 693-document answers had about 81k tokens of verification greps that found nothing new.

**What it does not move.** Context reads for attributes Trellis doesn't return, and greps that
stand in for paging (about 0.84M found only unfetched rows).

**Re-measure.** The build reports, on this repository with the real binary:

- the incoming-calls status distribution;
- the `causes` histogram for a sample of targets;
- how many documents the corrected gap test adds for `complete`.

## 9. Owner questions

1. **Ratify `textual`** for incoming-calls completeness, with:
   - the promise in [1.1](#11-the-promise), scoped to the selected captured documents at the
     basis, naming matched documents with one sample each;
   - the causes in [1.5](#15-what-each-gap-document-holds);
   - the list in [1.7](#17-not-promised).

   **Recommended: yes.**
2. **A code spelling in a gap.**
   - **`partial`, with a candidate (recommended, the issue's rule).** `textual` then means
     "Trellis believes the rows are all the sites".
   - **`textual`, with a candidate.**
3. **The `partial` label on a `textual` answer.** Keep it `true` (recommended), or set it to
   `false`.
4. **Aliases in the name set for calls.** Not in 0.3 (recommended). Revisit them together with
   lifting the `aliases` limit.
5. **References.** Defer a reference `textual` until #1789's fallback probe is built, then
   define and ratify its own promise (recommended). This note asks for no narrower alias,
   N(M)-opening or witness rule.
6. **The residual risk** of [1.7](#17-not-promised): a file Trellis never captured, reached
   only through a macro defined outside the searched documents. **Recommended: accept it**,
   only as part of a promise that is explicitly about the pinned, selected, captured
   documents, as the note and the amendment say. It is not a stop signal for a
   repository-wide or live grep. An observed include or module of unknown source always
   blocks.
7. **The #1738 corrections** of [1.5](#15-what-each-gap-document-holds) (include-capable
   gaps) and [2.2](#22-companion-leading--in-a-direct-include) (a direct leading `..`). Land
   them first, on their own, as supervisor-ratified #1738 fixes (recommended). They tighten
   `complete` where Prime's controls show it is unsound today. The leading `..` relaxes it only
   for a proved direct anchor.
8. **Call graphs.** `complete` and `partial` only, in 0.3 (recommended).
9. **The #1790 payload exception.** The incoming-calls header may exceed #1790's
   fixed-retained-payload bound by the bounded new fields, about 2.7 KB at worst
   (recommended). The alternative is to keep #1790's bound by returning candidates only on
   request.
