# Design note: rust-analyzer settles Rust call gaps, calls first (#1789)

**Status:** Proposed, fifth revision. **Deferred to 0.4** by the owner on 2026-12-22, after the prototype's results
([section 1](#1-evidence)). A docs-only change with no product code. The amendment texts in
[section 12](#12-draft-amendment-texts) are drafts.

**What it is.** The owner decided on 2026-12-21, on
[#1789](https://github.com/SquashMerge/trellis/issues/1789), to extend the rust-analyzer
approach, calls first, with gaps inside a completed trigger in scope, and to use `rustc` only
as a checker. This note says how "who calls X" becomes `complete` for Rust. For calls it
replaces R1, R2's deferral and the build order in
[the earlier #1789 note](1789-target-scoped-reference-completeness.md), which stays the
design for references.

**What changed in this revision.** It carries the prototype's measured results, which replace the simulated ones as the
basis for a decision. It adds the ambiguous-macro refusal, a compact format 2, what narrower blocking could and
couldn't give, and the cost. A workspace whose inventory is missing now always withholds credit, with no exception for a
workspace proved disjoint. The standing principle is unchanged: **where a case is hard to prove, give no credit.**

## Summary

- **The rule.** A gap is *settled* when the driver has accounted for every call in every macro
  that touches it. Each call is recorded with its target, or proved to be one that can't run a
  function of this checkout by name. Anything else leaves the gap open.
- **It needs a new driver release,** qualified on three targets. Without one, no answer in this
  repository can be `complete`.
- **What it claims.** It covers rust-analyzer's own analysis, with `cfg(test)` on. That is not exactly any
  Cargo build. The answer names it, and lists its packages, targets, features and `cfg`.
- **The prototype failed its gate.** With every refusal in place it gave 0 functions here, 0 of the 30 questions and 0 of the
  8 hard2 functions. The gate was 60% and 6 of 8.
- **The cause here was a mistake in one refusal,** which read macro names from Markdown files. With that refusal switched
  off, the same records give 6,828 of 8,731 functions (78%), 19 questions and 6 hard2 functions, with no missed call found.
  The corrected refusal is written but has never been compiled or run, so 78% isn't a result of this design.
- **Three other Rust repositories gave 0.** One gap that could name any function blocks every function, and each of the
  three has at least one. This is the main problem, and correcting the refusal doesn't change it.
- **It adds almost no new callers.** [#1690](https://github.com/SquashMerge/trellis/issues/1690)'s slice 4 already lists about 99% of the macro calls that
  could be checked here. What this design adds is the word `complete`.
- **Two small changes to this repository are needed too:** a one-line edit and an ignore file.
  Without them the result is 0, whatever else is fixed.
- **`rustc`, under the same refusals,** was simulated at 6,564 functions (75%), 18 questions and 6 hard2 functions here.
  It has the same any-name problem elsewhere.
- **After an edit to a Rust file,** answers go back to `textual` or `partial` until the next full
  run finishes. That took about 5 minutes here.

## 1. Evidence

### What the prototype gave

An unreleased driver (slice 2a) ran three times on this repository at one pinned revision. The same evaluator applied
section 3's rule to its records, and compared them with recorded `rustc` facts. The evaluator was fixed and committed before
the second run.

| | Run 1 | Run 2 | Run 3 |
|---|---:|---:|---:|
| Change from the run before | — | Refuse inactive definitions and ambiguous macro names | Read macro names from tokens, not raw text |
| Functions `complete` (of 8,731) | 6,843 (78%) | **0** | **0** |
| Sampled 30, hard2 8 | 19, 6 | 0, 0 | 0, 0 |
| Functions wrongly `complete` | **2** | 0 | 0 |
| Macro uses refused as ambiguous | — | 17,353 | about 7,200 |
| Wall time, CPU | 357 s, 711 s | 412 s, 741 s | 548 s, 767 s |
| Peak memory | 11.1 GB | 10.4 GB | 8.4 GB |
| Sidecar (bound 128 MiB) | 123.9 MiB | 125.5 MiB | 125.5 MiB |

- **Run 1's two wrong answers** were functions with two `cfg` versions, where the analysis had only one. The `inactive` rule in
  section 2 fixes them.
- **Runs 2 and 3 failed on which files the refusal read.** Run 2 counted a `macro_rules!` quoted in a string. Run 3 still counted
  ones quoted in this repository's own design notes, which made every `format!` and `env!` ambiguous. A one-crate
  workspace with a single Markdown line reproduces it.
- **The correction hasn't run.** Reading only files the compiler could load is written, with its test cases, but not compiled. A
  fourth run was cancelled when this work moved to 0.4.
- **With the ambiguity refusal off, run 3 gives** 6,828 functions (78%), 19 and 6, with no missed call found. It is an estimate of
  what the correction could give, not a safe setting: the refusal exists because rust-analyzer chose the wrong macro in 3 of 21
  test cases.

**The same driver on three repositories it was not tuned on:**

| Repository (production functions) | `complete` | What could name any function |
|---|---:|---|
| thiserror 2.0.21 (15) | 0 | An `OUT_DIR` include, a `compile_error!` in inactive code, and a test file that no captured target compiles |
| terminfo 0.9.0 (64) | 0 | An `OUT_DIR` include, and 508 uses of a macro whose expansion has built-in derives |
| A private Rust repository (4,435) | 0 | A missing workspace member, macros with built-in derives, and test modules that several test targets load |

No call was found missing in any of them. With nothing `complete`, that says little.

### Why one gap blocks everything, and what narrower blocking gives

A gap that could name any function blocks every function. Three limits on that were sized from the saved records:

- **Reach:** no crate that could load the file depends on the function's crate.
- **Visibility:** the function's own visibility keeps it out of every module the file can be.
- **Uncompiled:** no captured target compiles the file.

**Reach and visibility aren't sound as stated.** Each has a counterexample that compiles and runs. A gap that can't name a function can still
define a macro, re-export a module or add a trait implementation, and so change what a call *elsewhere* reaches. A trait's method
breaks both too, because a crate can call an implementation it doesn't depend on.

**What survives, called strict here:** set a gap aside only when no crate that can see its file can name the function, and only for
free functions and inherent methods. That is an argument with tested counterexamples, not a formal proof. Setting aside a file that no target compiles is sound only if the
answer lists it. That was 4 files here, 37 in thiserror, 0 in terminfo and 69 in the private repository.

Two direct causes were sized the same way: reading a build script's output as source, and accounting for built-in derives inside
a macro.

| Functions `complete` | Neither cause fixed | Both fixed | Both, with strict narrowing | *Unsound: all three limits as stated, neither cause fixed* |
|---|---:|---:|---:|---:|
| This repository, ambiguity refusal off | 6,828 (78%) | 6,828 (78%) | 7,113 (81%) | *7,274 (83%)* |
| thiserror | 0 | 0 | 0 | *0* |
| terminfo | 0 | 39 (61%) | 39 (61%) | *20 (31%)* |
| The private repository, its missing member tolerated and listed | 0 | 0 | 1,947 (44%) | *2,333 (53%)* |

- **The last column must not be quoted as a result.** It is here to show what the unsound rules would have claimed.
- **For terminfo, both causes are needed.** Either one alone gives 0. Its generated file is only data, and thiserror's is one re-export.
  A generated file that holds calls would need a new run to size.
- **For the private repository, the derive fix and strict narrowing are both needed.** Strict narrowing alone gives 0.
- **thiserror stays at 0 whatever is built.** All 15 of its functions are trait methods. Trait methods are 17% of terminfo's functions,
  14% of the private repository's and 9% of this one's. No narrowing helps them.

### What it adds to the caller lists

Calls inside macros to functions of this repository that `rustc` confirms, against an index built by #1690's slice 4:

| | To `src/` functions that aren't tests | To every function |
|---|---:|---:|
| Listed by the native index | 7,641 | 15,105 |
| Listed by #1690's slice 4 | 524 | 892 |
| **Only in this prototype's records** | **104 (1.3%)** | **107 (0.7%)** |

24 `src/` functions would gain a caller. None of the 30 questions or 8 hard2 functions would change. 95 of the 107 are made by a
macro's body or a derive, which is what #1690's slice 5 is for.

### What wasn't checked

- **Most calls to a trait's implementation.** `rustc`'s saved facts and the prototype both name a trait call by the trait's method,
  never by the implementation it runs. So "no missed call" says nothing about implementations in general. The table above
  leaves them out too: up to 958 more trait calls in macros here have a name that some implementation here also has.
- **33 of the 6,828 functions are implementations, and those were checked** against a separate `rustc` record of which
  implementation each call runs. One answer lacks callers: an `add_assign`, run by two `+=` operators. For the other 32, the record has no
  call. But it doesn't cover auto-deref or calls made inside libraries, which is how `deref` and a serde visitor normally run. None of the 33
  answers shows a caller, so `complete` with an empty list would mislead there unless the answer states that limit.
- **364 source calls and 81 calls in macros** are in the driver's records with no `rustc` outcome at that token. They aren't explained.
- **The corrected ambiguity refusal,** and its rule for files that can't be read (section 2).
- **Everything in the simulation's list below,** apart from the driver's own output.

### The earlier simulation

**These figures came before the prototype and are kept for comparison.** They didn't apply the rule that every workspace's inventory
must be present, or the ambiguity refusal, so they aren't evidence that the design passes its gate. They say "no other misses
detected by this simulation", not "no false answers". The inputs are recorded output of the released driver, recorded `rustc` facts, and an index of this repository. A
function counts as `complete` only when nothing would make its answer `partial`.

**What the simulation leaves out:**

- **It has no output from a new driver.** It assumes that one records each call the released driver already
  resolves, and that it finishes the 1,272 triggers that stop at depth 16. Any call it can't place lowers the
  figures.
- **No product code ran.** Paging, cuts, stale evidence and build identity aren't exercised.
- **Multiplicity isn't compared.** A generated call is matched by its trigger, not by its count.
- **One revision of one repository.**

| Every reason counted | Functions (of 8,731) | Sampled 30 | hard2 8 |
|---|---:|---:|---:|
| **This design** | **6,445 (74%)** | **17** | **6** |
| The last revision | 6,515 (75%) | 17 | 8 |
| Depth limit left at 16, either repository change missing, or no driver change | 0 | 0 | 0 |
| `rustc`, same refusals | 6,564 (75%) | 18 | 6 |
| `rustc`, without the loaded-once refusal | 6,764 (77%) | 18 | 8 |

**What each refusal costs.** Each row drops one refusal and keeps the others:

| Refusal | Functions it costs | Questions | hard2 |
|---|---:|---:|---:|
| Source loaded more than once | 182 | 0 | 2 |
| #1813's `literal` candidates kept | 80 | 0 | 0 |
| Inactive code | 6 | 0 | 0 |
| A built-in derive may call it | 2 | 0 | 0 |
| A `cfg` in the gap | 0 | 0 | 0 |
| A `cfg` in the macro's own text | 0 | 0 | 0 |
| Trait dispatch, blocking by name ([section 3](#3-the-settlement-rule)) | 0 | 0 | 0 |
| *Trait dispatch, keeping the whole gap open (rejected)* | *6,445* | *17* | *6* |

**Wrong rows: 0. Sites wrongly ruled out: 0. Missed calls: one function,** counted as `complete`
above. `cli_producer_names` is called from a clap helper attribute at `src/main.rs:524` and `537`. The
released driver marks both derives `complete` and records neither call. The new driver must record
them, or leave the trigger open. That is an acceptance test.

**What still blocks,** with everything built:

| Reason | Functions | Only reason for | Questions |
|---|---:|---:|---|
| A call site with no proved target | 1,978 | 1,059 | `as_str` ×2, `canonical` ×2, `module`, `code`, `text`, `write`, `new`, `read` |
| The name in an open gap | 752 | 177 | `row`, `canonical` ×2, `code`, `literal`, `rows`, `new`, `read` |
| A helper string (#1813) | 477 | 80 | `text`, `write`, `new`, `read` |
| Trait dispatch in a gap | 172 | 0 | `write` |
| A built-in derive may call it | 102 | 2 | None |
| A call whose target has no known declaration | 51 | 0 | None |
| Not in the analysed build | 30 | 15 | None |
| A call under another name (`use X as Y`) | 9 | 7 | None |
| Defined in a file loaded more than once | 8 | 2 | None |

387 of about 34,600 gaps stay open: 189 have no credited run, 98 are in files loaded more than once,
41 hold a `cfg` and 59 have some other cause.

## 2. The driver change

### Format 2

The sidecar goes from format 1 to format 2. The SCIP output doesn't change.

**For each trigger:**

```
"callees": {"total": 9, "recorded": 2, "outside": 4, "dispatch": 1, "indirect": 1, "open": 1},
"dispatch": ["fmt"],
"needs": [14]
```

`total` comes from a separate pass that counts calls and method calls from syntax alone. The driver
then classifies each call by **what it resolves to, not by how it is written**:

| Class | What it holds | Effect on the gap |
|---|---|---|
| `recorded` | Exactly one free function or inherent method of a document in this run | A record in `calls` |
| `outside` | A constructor, or exactly one free function or inherent method outside the checkout | None |
| `dispatch` | Any call to a trait's method, whoever owns the trait, whether or not an `impl` was picked | Its name goes in `dispatch` |
| `indirect` | Proved to be a closure, a function pointer or an `Fn` value | None: the `functionValues` limit |
| `open` | Everything else | The gap stays open |

- **Exact resolution comes first.** A callee whose type is one exact function item is recorded, whatever its
  spelling: `({ chosen })()`, `(chosen)()`, and `let f = crate::chosen; f()`, which `rustc` compiles to a direct
  call. `let f: fn() = crate::chosen; f()` goes through a pointer, so it is `indirect`.
- **`dispatch` holds the trait slot's own name,** from its declaration, not the name at the call. `let f = T::r#type;
  f(v)` adds `type`. Names are normalized as the query's are. If the slot or its name isn't certain, the call is
  `open`. An entry that counts dispatch calls but lacks their names is rejected.
- **The arguments and bodies are still walked.** Calls inside a closure are counted like any others.
- **"Outside" means outside the checkout, not outside the crate.** A function of this checkout in a
  file the run didn't emit is `open`.
- **A `dispatch` call to a trait or `impl` of this checkout** also gets a record, so it can be shown.
- **`open` includes** a callee that doesn't resolve or has more than one candidate, a function with no
  source position, and anything whose mapping is ambiguous. The driver takes no first match and no fallback
  name.

**The trigger itself is not `complete`** when any of these is true:

- **A `cfg`, `cfg_attr` or `cfg_eval`** appears in its input, in an enclosing item's attributes where a
  derive or attribute macro took it, or in any of its expansions. rust-analyzer can strip such
  code before the walk sees it, so no count would show the loss.
- **A macro in it isn't identified,** or an expansion fails, or is cut by a limit.
- **It loads a file,** by `mod name;` or any `include!`.
- **A macro it invokes could be another macro.** rust-analyzer reads a function body with the `macro_rules!` that are in
  scope where the module ends, not at the call. So when a name is declared twice, a call before the second declaration
  gets the second one's body, and its record is exact and wrong. **The general rule: where a macro's name could mean
  more than one thing, the driver refuses.** That covers a name that two `macro_rules!` in the workspace declare, in
  whatever file, body or `cfg`; one that an `as` also gives; one that a loaded crate's root also exports; a use before
  the only declaration; and a macro that another macro defines.
  **Which files declare names.** Every `.rs` file in the checkout, plus every other file that a `mod`, a `#[path]` (inside
  a `cfg_attr` too) or an `include!` loads in any configuration, and what those load in turn. A quoted definition in prose
  declares nothing. If a load's file can't be worked out, such as a computed path or `OUT_DIR`, then a bare macro name is ambiguous in every
  crate that could load that file and every crate that depends on one. *This paragraph is written in the prototype and untested.*
- **An expansion defines a macro.** That macro's body holds calls that nothing may ever expand, just as a source
  `macro_rules!` body does.

**For each document:**

- **`calls`:** `{trigger, target: [path, line, start, end], at, n}`, one per trigger, target and place.
  `at` is the source token, or `"body"` or `"generated"`. Every expansion of a token is visited, so
  `duplicate!(run)` gives two records.
- **`inactive`:** the ranges its `cfg`s turn off, and every function the analysis has no definition for. One name with
  two `cfg` versions resolves to the active one, so the other can't be `complete`.
- **`instances`:** how many times the run loaded the file.

**Compact from the start.** The prototype's sidecar kept format 1's rows and came to 123.9 MiB here, against a bound of
128 MiB. That is no margin, and the calls aren't the cause. Format 1 writes a symbol's whole string in every row that uses it.
So format 2 has two different encodings:

- **One `symbols` table for the run.** `generated` and `members` rows hold an index into it. A missing, repeated or
  out-of-range index rejects the sidecar.
- **`uses` and `generated` rows are arrays with fixed columns.** `uses` drops its `range`, which the SCIP occurrence it names
  already gives.

| Part | Rows | As in format 1 | Compact (measured, not built) |
|---|---:|---:|---:|
| `generated` | 478,589, of which 471,968 name a symbol outside the checkout | 67.2 MiB | 5.6 MiB, plus 0.2 MiB for 2,496 symbols |
| `uses` | 251,783 | 20.2 MiB | 3.4 MiB |
| Call accounting, as this section defines it | 61,870 triggers | — | 6.5 MiB |

These rows are only re-encoded: none is dropped. The rest of the prototype's bytes are trigger fields, `members`, and debug columns
that format 2 doesn't have.

### Source loaded more than once

`instances` counts **every place** that brings the file into the run, not the crates it is in:

- each module in each crate's module tree whose source is that file, a crate's root module included, so
  `#[path = "../shared.rs"]` in two modules counts 2;
- each *expansion* of an `include!` of the file. One written `include!` that a macro repeats counts each time.

A `mod name;` inside a function body, or written by a macro, isn't in that inventory for certain, so
the file it loads counts as unknown. **If a load's destination isn't known,** any file of that workspace could be
loaded again, so the whole workspace gets no credit. A load that is known to go to `OUT_DIR` or outside the
checkout doesn't have that effect. Trellis adds up the counts from every credited workspace.

**A count of 1 proves one load only when every workspace's inventory is present.** The required list is every Cargo
workspace and standalone package whose manifest is in the captured revision. If one failed, is missing, or was withheld
for an unknown load, it could load any file again and call any function. So **nothing in the checkout gets credit.**

**There is no exception for a workspace that looks disjoint.** An earlier revision allowed one when the captured sources wrote no
`include!` and used no third-party macro. That isn't enough: a local macro can take the name `include` as an argument and write
`$loader!("../shared.rs")`. Leaving a workspace out of the corpus is a separate decision, reported as such, and not a proof.

Naming the workspace in the answer's coverage isn't a substitute. Here `drivers/pyrefly` and
`drivers/rust-analyzer` must load, with their `vendor/` tree prepared, or be ignored. The prototype ran the second with its
tree prepared. It left `drivers/pyrefly` out, as a corpus decision.

**Any count but 1 means no credit:** the file's gaps stay open, its call sites stay unproven, and a
function declared in it can't be `complete`. So two definitions never share one position key.
`first_crate` isn't used. `Semantics::file_to_module_defs` gives the modules of a file, and the
includes come from the expansions.

Here that covers 13 of 832 files, mostly `tests/support` and `tests/common`. They hold the callers of
`open_for_tests` and `retry_admission`, which is the whole loss in hard2. Moving them to one support crate
would load each once. So would a later driver that merges every instance. Neither is proposed now.

### Limits

- **Depth goes from 16 to 512.** `serde_json::json!` handles one token per level, so 16 stops 723 of its uses.
- **Work is bounded too:** 4,096 expansions, 1,000,000 syntax nodes and 64 MiB of expanded text per
  trigger. The walk uses a list, not recursion, so depth doesn't use up the stack.
- **Past any bound,** the trigger is `depthLimit` or `workLimit`, and its gaps stay open.
- **The sidecar** keeps its bound of 128 MiB. A run over it gives no credit. The compact rows are what make room.

### What Trellis checks at import

1. **The run** is a credited run ([section 5](#5-freshness)), whole and inside its bounds.
2. **The document** has the captured hash, a complete entry and one instance.
3. **The sums:** `total` is the sum of the classes, the records' `n` add up to `recorded` plus the shown
   dispatch calls, and every `n` is positive.
4. **The closure:** each trigger in `needs`, followed to the end, exists and passes. A missing, repeated,
   cyclic or capped one fails.
5. **The blockers:** a `dispatch` name blocks even when no row could be shown for its call. A record whose target
   Trellis can't identify opens its trigger, since there is no target to block.
6. **The records:** each key is unique, each place is an active range of the document, and each target is a
   function Trellis has at that exact position, in a document with one instance.

A failure leaves those gaps open. **Trellis can't detect a call the driver left out or put in the wrong
class.** Only qualification and the checker can.

### Qualification on three targets

For `aarch64-apple-darwin`, `aarch64-unknown-linux-gnu` and `x86_64-unknown-linux-gnu`:

- **The existing equality harness,** with the SCIP output unchanged.
- **Calls against `rustc`,** on the fixture and on this repository, as multisets.
- **One case for each class, refusal and limit,** including a failed build script, a proc macro
  that doesn't load, and a target root that is missing.
- **Time, peak memory and sidecar size,** against the released driver.

### Size and risk

| | v2 (#1807, as built) | Format 2 (estimate) |
|---|---:|---:|
| Product lines in the driver | about 1,590 | 900–1,200 |
| Test lines in the driver | 784 | 700–900 |
| Release and qualification | Three targets | The same |

**It is somewhat smaller than v2, and riskier per line.** A mistake in v2 lost coverage. A mistake here can
make a wrong answer `complete`. The refusals remove the parts I couldn't bound: loads, `OUT_DIR`,
per-instance contexts and choosing an `impl`. What remains is one walk, one classifier, one
inventory of files and the context list.

**The main unknown** is how many calls the classifier leaves `open`. So the driver starts with an
unreleased prototype. **If its real output gives fewer than 60% of functions or 6 hard2
functions, stop** and take `rustc`, or a smaller goal, to the owner. There is no slack on hard2.

## 3. The settlement rule

A Rust `callee` gap G in document D is settled when **all** of these hold:

1. **D has credit:** it passes the run and document checks above.
2. **G is active and holds no `cfg`.** No `inactive` range touches it.
3. **A macro's gap:** some trigger contains G. Every trigger that overlaps G, and all they need, is
   `complete` with `open: 0`, and no skip is recorded in G or, without a place, in D.
4. **A derive's or helper attribute's gap:** every derive on the item passes the same test, or is a
   built-in derive as defined below.
5. **Every other macro or attribute around G settles by itself.** An attribute macro on an enclosing item, or
   a second attribute on the same one, needs its own trigger. A completed sibling proves nothing about it.
6. **A built-in attribute's gap:** the driver resolved the attribute to the compiler's own, and it is one that
   takes no function name.
7. **No other blocker applies.** An `unread`, `include` or any-name cause in the same document stays.

**These never settle:** a `macro_rules!` body, since it may have arms nothing expanded; a gap with no
trigger; and anything Trellis's own inventory lists that the driver didn't report.

**A direct `include!("file.rs")`** in source, resolved to the compiler's own macro and naming a captured
document, needs no credit of its own: #1738 already follows it and searches that document's text. That is the existing textual
rule with its existing fallbacks. It isn't a proof about the calls in the included file, which needs that file's own
credit and an instance count of 1.

**Trait dispatch blocks by name.** Keeping the whole gap open would leave 4,802 more gaps open and give 0
answers, because `format!`, `assert_eq!` and `json!` all make trait calls. Instead, a `dispatch` name N in a gap
blocks X named N, unless X is **proved to be a free function or an inherent method**. A declaration whose kind isn't
proved is blocked. This is sound:

- A call to a trait's method N runs either the trait's default body or the method N of some `impl`. Rust gives
  an `impl` no way to use another name.
- So it can't run a free function or an inherent method directly. If the body it runs calls X, that call has its
  own site.
- It doesn't matter who owns the trait or which `impl` runs, so nothing rests on rust-analyzer's choice.

Blocking *every* function named N, which needs no such argument, would cost 26 functions and one
question.

**Built-in derives** aren't expanded by rust-analyzer. The driver accepts only the compiler's own `Clone`,
`Copy`, `Debug`, `Default`, `Eq`, `Hash`, `Ord`, `PartialEq` and `PartialOrd`, by definition. Each
adds a fixed set of `dispatch` names, larger than it needs. That is allowed only if the compiler's own expansion
code, at the pinned toolchain, is shown to make no other call to a function of the checkout. A passing fixture isn't
that proof. A derive without it, and any other unexpanded derive, is `open`.

**Where indirect calls stop blocking.** Old C5 clause 6 kept a gap open for any call without a name. Now a call
*proved* `indirect` doesn't, because the published `functionValues` limit already says that Trellis doesn't follow
it. That is a limit of the answer, not proof that the call can't reach X. An unproved one is `open`.

## 4. What the answer claims

**It is rust-analyzer's test-enabled analysis, not a Cargo build.** As the pinned driver loads it, rust-analyzer
0.0.346 turns on `cfg(test)` for local crates, adds `cfg(rust_analyzer)`, and analyses each target once. In a real `cargo test`, the
library is built twice: plain for the crates that use it, and with `cfg(test)` for its own tests.

So `complete` here means: **in the listed analysis, every call to X that Trellis's relation covers is
shown.** It doesn't mean "in `cargo build`" or "in `cargo test`". A `#[cfg(test)]` item that hides a function can
make the two differ. Of 39,825 calls in gaps here that `rustc` compiled both ways, none does. Whether that is
enough for `complete` is [question 2](#13-questions-for-the-owner).

```
completeness.builds: {analysis:"rust-analyzer 0.0.346", toolchain:"1.99.1",
  triple:"aarch64-apple-darwin", cfg:["test","rust_analyzer","debug_assertions"],
  roots:[{root:".", targets:["lib","bin:main","test:core",…], features:["default","test-support"]},
         {root:"tools/metrics-oracle", targets:["bin:main"]}]}
```

- **Each package's targets are named,** with its features. A shared value is written once. A
  package whose build script adds a `cfg` lists it.
- **`cfg` holds what differs** from the toolchain's own set for that triple, additions and removals. A package or
  target whose set differs from the shared one lists its own. A host target, such as a build script or proc macro,
  gives its role, and its triple if that differs. A difference that can't be written down means no credit.
- **It is read back from the loaded graph.** If a target root doesn't load, or a build script, proc macro
  or `cargo metadata` fails, the workspace gives no credit.
- **At most 2,048 bytes.** This repository's eight workspaces need about 1.2 KB. If the list doesn't fit,
  the answer isn't `complete`.
- **All the evidence is from the same analysis.** Rows, exclusions and bindings used by a `complete`
  answer come from the listed run. A target that isn't active there keeps the answer below `complete`.

**The checker can't use plain `cargo test` for all of this.** It needs compiler runs with each context's `cfg`,
features and dependencies, or a proof that a Cargo target matches it. A context without either isn't
promoted. The 39,825 calls are a sample from one repository, not a proof that the two agree.

`drivers/pyrefly` and `drivers/rust-analyzer` need a `vendor/` tree that isn't in the checkout. Without it they
get no credit, and they hold back the rest ([section 2](#source-loaded-more-than-once)).

## 5. Freshness

**A full emission isn't a full run.** The driver's `full` step writes everything again from the
analysis it already holds. It doesn't reload the crate graph or run build scripts.

**A new process isn't enough either.** Cargo reuses a build script's stored output when its declared inputs haven't
changed. In the reviewer's compiled test, a run with the same target directory kept an old `cargo:rustc-env` value, and
a clean one gave the new value.

**A credited run** does all of this:

1. It starts a new driver process, which loads the crate graph and the proc macros.
2. **It uses a target directory of its own, empty at the start** for this checkout's build scripts and proc macros.
   So each of them runs, or is built, for this run. Registry dependencies may come from a cache keyed by the lock file,
   toolchain, features and flags.
3. It emits every document from that state, with nothing reused from a delta cache.
4. **It checks what it read, not what is on disk now.** The driver reports the hash of every checkout file it loaded.
   Each must equal the captured source.
5. **It checks what Cargo compiled.** The files that rust-analyzer loaded don't include everything a build script or proc
   macro was built from. Cargo's dep-info lists those files for each unit. Every one that is inside the checkout must have
   its captured hash, before the build starts and after the run ends, in a work tree that only Trellis writes. A unit
   without dep-info, or a listed file that isn't captured, means no credit for the workspace.

**The seal** is the source revision, the artifact, the driver's pin, and a fingerprint of the build inputs: manifests,
lock file, Cargo configuration, toolchain, the paths the driver tracks (`build_inputs`), each
`rerun-if-env-changed` value, and the environment Trellis passes on. Import, publication and a pinned read compare
it with the published revision. Any mismatch gives no credit.

**What remains.** A build script or proc macro can read something it doesn't declare: a clock, the network, or another
file. Its `cfg`s, environment values and macro output can then change with no edit that Trellis sees. So the claim is about
**this recorded run**, and a later run could differ. A workspace whose build script declares nothing gets
Cargo's default, its whole package. Whether that limit is acceptable is part of
[question 2](#13-questions-for-the-owner).

**What this means in use:**

- **Any edit to a Rust file or build input drops the credit** of every workspace that uses it. An
  answer needs all its workspaces, so one expired workspace is enough to lower it. Rows stay, with their
  own freshness, and the note says "waiting for a full rust-analyzer run".
- **Delta runs restore no credit.** They still update bindings.
- **The full run** took 305 s and 9.9 GB here, from a cold start on a busy machine. **During active Rust editing,
  an agent will rarely see `complete`.**

## 6. The last blockers

Three files here hold a gap that could name any function. Each alone makes every answer `partial`. The prototype's figures
assume all three are fixed, and that `drivers/pyrefly` is ignored as well.

| File | Fix |
|---|---|
| `tests/semantic/proptest_native_first.rs`: `concat!` in a `macro_rules!` body | Pass `stringify!($test)` and let the function add the prefix: one line |
| `tests/fixtures/resident-ra/build-inputs/gen`: `include!` from `OUT_DIR` | A root `.ignore` file |
| `tests/fixtures/scip-rust-analyzer-shared-keys/workspace`: `items! { mod inner; }` | The same file |

**`OUT_DIR`: three options.**

| Option | Cost | Result here |
|---|---|---|
| **1. Leave it blocking, and change this repository** | Three lines in `.ignore`, with `drivers/pyrefly` | No `OUT_DIR` gap left |
| 2. Keep a sealed copy of the generated bytes, and detect changes | A bounded store, new rules for races and missing output, and a change to ruling 10 of #1795 | The same |
| 3. Claim only the bytes recorded at the time | A ruling, and an answer whose text says so | The same |

**I recommend option 1.** Ruling 10 of #1795 then stands unchanged, with its cause order and its
`unverifiedIncludes` count, and there is nothing to ask the owner. Both fixtures are input to a driver test, not
code of this project, and the harness copies them with its own rules. Trellis already honours a root
`.ignore`. The cost is that Trellis, and tools such as `rg`, no longer search those two directories.

**For users,** a repository that includes generated Rust gets no `complete` until option 2 or 3 is built. Two of the three
other repositories have such an include in the crate itself ([section 1](#1-evidence)). So for anyone but this repository, option 1 isn't enough.

**The ignore file changes what is searched, so it is a separate decision.** It doesn't show that those files have no
calls. The benchmark must run the same tasks on both the old and the new corpus, and say what was left out. Without it, this
design raises nothing here. Both shapes stay in the adversarial fixture, where they are searched.

## 7. What the answer must show

- **Format 2's records are the rows.** A call with a source token gives #1690 slice 4's row directly, whatever the
  SCIP occurrence at that token says. So `duplicate!(run)` gives one row for each of its two targets.
- **Rows carry `count`,** which is the record's `n`.
- **A record without a row blocks its target.** That holds whether admission refused it, the join failed or
  a cap cut it. A row on an earlier page of the same pinned read (#1700) counts as shown.
- **A generated call** needs #1690 slice 5's row, and blocks its target until that lands. The clap helper calls
  are of this kind if their span doesn't map to a token.
- **A `literal` candidate** (proposed in #1813, which is still open) stays unless a record's `at` is that exact
  string. A generated row on the derive doesn't prove which string it came from.
- **`#[serde(with = "codec")]`** names no function. If the derive settles, its calls are recorded. If not, the gap
  stays open. This design relies on no limit for it.
- **A call under another name** (`use X as Y`, or `let y = X; y()`) is a call to X like any other: its row settles it, and
  without that row X stays below `complete`. A `use X as Y` in a document without credit also keeps X below it, because
  the calls there aren't known.

**Surfaces.** Standalone `trellis_incoming_calls` and Explore's `callers` change. Outgoing calls, call graphs
and references don't, and #1793 still withholds Rust reference credit. Settled gaps leave the inventory before
#1795's causes apply, so a status can only go up.

## 8. Ruling a call site out

A call site spelled like X is *unproven* until a binding shows where it goes. Two more bindings can show that it
doesn't name X. Both need a credited document, an active call with exactly one target in this analysis,
and X active in the same analysis.

- **A local value.** The callee is a plain name that the driver proved to be a closure or a pointer held in a
  variable of the same document, and X isn't local. A variable that holds an exact function item is a call to that
  function, so it never counts here. This says only that the site isn't a *direct* call to X. A value holding X
  is the `functionValues` limit. Parameters, fields, nested functions and inferred callables stay
  unproven.
- **A trait's method.** The call is a `dispatch` call, and X is proved to be a free function or an inherent method. The
  argument is [section 3](#3-the-settlement-rule)'s.

SCIP's `local N` doesn't tell a variable from a parameter, so the driver marks each site with its kind. In the last
revision's model these two bindings gave 761 functions and 4 questions. They ship with settlement.

## 9. The same standard for `rustc`

| | rust-analyzer, format 2 | `rustc` |
|---|---|---|
| Functions, questions, hard2 (simulated) | 6,445 (74%), 17, 6 | 6,564 (75%), 18, 6 |
| If files loaded more than once are covered | 6,627 (76%), 17, 8 | 6,764 (77%), 18, 8 |
| Basis | A simulation. The prototype gave 0 ([section 1](#1-evidence)) | Measured by the spike's probe |
| Files in several crates | A new mechanism | Compiled once per crate already |
| One file twice in one crate | A new mechanism | Also needs work: both instances share one position |
| What it claims | Its own analysis | A named Cargo build |
| Full run here | 277 s of CPU, 9.9 GB | 103 s of CPU, 4.0 GB, once dependencies are built |
| `complete` again after an edit | After a full run | After recompiling what changed: 30 s of CPU for the library alone |
| What ships | One pinned driver per target, as now | A compiler plugin on unstable internals, matched to each project's toolchain |
| Code that doesn't compile | Still analysed | No facts at all |

**No recommendation between them for 0.4.** The earlier one was to let the prototype decide, and it failed its gate. `rustc` has the
clearer claim and would have the same any-name problem in other repositories, since `OUT_DIR`, uncompiled files and shared test
modules aren't rust-analyzer's fault. It would also tie Trellis to every project's compiler, which is why the owner made it a
checker only.

## 10. Checking it with `rustc`

**Slice 1 is cleared and being built separately.** This section is what settlement needs from it. It is
repository tooling and never ships.

- **It reads the product:** real standalone and Explore answers, paged to the end at one pin.
- **It has its own list of expected contexts,** recorded without the driver.
- **It compares multisets of calls,** both ways, by exact target, context, and source token or expansion.
- **Its fixture assertions don't depend on `complete`.** The released driver must fail on `duplicate!` even when
  nothing is promoted.
- **Anything unmatched fails,** and so does an empty or skipped case, or fewer results than the recorded floor.
- **A trait call is joined to an `impl`** only on `rustc`'s evidence.
- **It is shown able to fail,** on a dropped, mistargeted, wrong-class, miscounted or cut row; a missing `needs`
  edge; a stale run; hidden inactive code; and two builds that look the same.

| Fixture case | What must happen |
|---|---|
| `duplicate!(run)`: one token, two functions | Both list the call |
| A clap-like helper attribute | The call is shown, or its target is blocked |
| `shared.rs` in a library and a binary | No credit, as caller or as target |
| `shared.rs` in two modules of one crate, and one file in two `include!`s | The same |
| `#[cfg(test)] let chosen = \|\| 23;` over a function `chosen` | Right for the listed analysis only |
| A `cfg` in a macro's input, its output and an enclosing derived item | The gap stays open |
| `.fmt()` through `Display`, with an `impl` here | Blocks that `impl`'s `fmt`, and nothing else |
| `({ chosen })()`, and `let f: fn() = chosen; f()` | The first is recorded. The second is `functionValues` |
| A macro that recurses 20 times, and one past each limit | Settled, and left open |
| `mod` from a macro, and `OUT_DIR` | The gap stays open |
| A second workspace loads the file, and its run fails | No credit, as with two loads. Never credit for one |
| The same, where the load is written by a local macro given the name `include` | No credit for any caller or target |
| Markdown that quotes a `macro_rules!`, and the same text in a string | Declares nothing |
| `include!("macros.txt")` or `#[path = "x.txt"] mod m;` that redefines `format`, the second also behind an inactive `cfg_attr` | `format!` is refused |
| An `OUT_DIR` include that defines `vec` | `vec!` is refused in that crate and those that depend on it, and nowhere else |
| A `cfg` that removes a call before the expansion is walked | The gap stays open, though the tree looks clean |
| A build script's source changes, and Cargo reuses or compiles other bytes | No credit |
| A trait method's name, and a same-name function whose kind isn't proved | Blocked |
| Each built-in derive | `rustc`'s calls match the driver's fixed names |

## 11. Slices

| # | Slice | Needs | Done when |
|---|---|---|---|
| 0 | **#1813** and **#1690 slice 4** | — | Merged. Neither gives credit |
| 1 | **The checker** and fixture (cleared, in progress) | — | It fails on every injected fault |
| 2a | **A driver prototype,** unreleased (cleared, in progress) | — | It passes the gate below. Otherwise stop |
| 2b | **The driver release** | 1, 2a, question 1 | Qualified on three targets |
| 3 | **Read format 2** and pin the driver | 2b | Every import check has a failing test. No answer changes |
| 4 | **Settlement,** exclusions, `builds`, rows from records | 0, 3, question 2 | Built, but **not switched on** |
| 5 | **The two repository changes** | — | No document here holds every name |
| 6 | **Generated rows** (#1690 slice 5) with `count` | 4 | The clap and serde calls are listed |
| 7 | **Switch it on** | 4, 5, 6 | The checker passes on this exact product, standalone and Explore |

**The prototype's gate: not passed.** Starting 2a needs nothing. *Accepting* its result needs slice 1's controls for the
refusals it relies on. Its real output must then give at least 60% of functions and 6 of 8 hard2 functions, with no
unexplained missed call. A load inventory, a `cfg` or a set of compiled bytes that can't be proved counts as a
refusal in those figures, not as credit.

**What shipping it would cost.** These sizes are a judgement, not a measurement. The prototype has about 1,050 lines of driver code so far, before
tests.

| Part | Rough size | What a user sees |
|---|---|---|
| A. Driver release, with format 2 | Large | Nothing |
| B. Trellis reads and stores format 2 | Medium to large | Nothing |
| C. List the calls recorded inside macros | Small to medium | 1.3% more macro calls here |
| D. Settlement, with the builds and uncompiled files listed | Large, and the riskiest: a mistake makes a wrong answer `complete` | `complete`, where nothing could name any function |
| E. Built-in derives inside macros, and build-script output | Small to medium, and medium | `complete` in crates like terminfo |
| F. Strict narrowing | Medium: it needs the crate graph and each function's visibility | `complete` in larger workspaces |

**It is one decision, A to F.** A to C alone add almost nothing over #1690. A to D alone gave `complete` in none of the three other
repositories.

**What comes next, in 0.4:** compile the prototype and pass its own tests, pass the new file cases above, and then make the fourth run under
the same evaluator and gate. If it fails, stop.

**Benchmark after slice 7.** A run between 5 and 7 must be reported as intermediate. Also report how often
answers were `complete` after the agent's own edits. The supervisor assigns the database schema and
`toolVersion` numbers.

## 12. Draft amendment texts

All **proposed**. Each goes in its own file with the slice that builds it.

**Covered by the rulings of 2026-12-21:** calls first; gaps inside a completed trigger; `complete` per build
with the builds listed; code that no build compiled stays a gap; `rustc` as a checker.

**Each of these needs its own ratification:** replacing C5; counting rust-analyzer's analysis as a build;
the two exclusions; the by-name trait rule; renamed calls blocking without a row; `count`; and when a `literal` candidate clears.

### 12.1 #1690's C5, for Rust incoming calls (slice 4)

| C5 clause | Now |
|---|---|
| 1. The document is fully inventoried | **Kept**, plus: a credited run, and one instance |
| 2. One trigger covers the gap exactly | **Replaced**: a trigger contains it, and every one that overlaps it passes |
| 3. The expansion finished, nested ones included | **Kept**, through `needs`, and with no `cfg` or loaded file |
| 4. Every descended occurrence is annotated | **Replaced** by the sums over `callees` |
| 5. Nothing unresolved, every record admitted | **Kept**: `open: 0`, and every record admitted |
| 6. Every invocation is represented | **Changed**: a call proved `indirect` no longer blocks. Every other unrepresented call does |
| 7. No skip blocks the region | **Kept**: a skip in the gap, or one without a place in the document, keeps the gap open |
| 8. The references are covered too | **Dropped** for calls, along with R1. References get no credit, and #1793 stands |

> For a Rust `callee` gap and an incoming-calls answer, a gap is settled when all of these hold.
> (a) Its document has the captured hash and exactly one instance, in a credited run whose seal matches. Every required
> workspace's load inventory is present.
> (b) The gap is active and holds no `cfg`.
> (c) A trigger contains it, and every trigger that overlaps it, with everything those need, is complete with
> `open: 0`.
> (d) Every other macro or attribute around it settles by itself.
> (e) No located skip in it, and no unlocated skip in its document, is recorded.
> A `macro_rules!` body, and a region the driver didn't report, never settle. `open: 0` alone proves nothing
> about a region that wasn't inventoried. Missing, capped, stale, rejected or ambiguous evidence leaves the gap
> open. Other causes in the document stay. Outgoing calls, call graphs and references get no credit.
>
> A trait slot's declared name, called in a settled gap, keeps every declaration of that name below `complete`,
> unless it is proved to be a free function or an inherent method, and whether or not a row for that call exists. A dispatch call whose slot name is unknown leaves the gap open.

### 12.2 The driver's sidecar, format 2 (slices 2 and 3)

> The sidecar's format is 2; the resident protocol's version is separate and changes only if its messages do.
> Each trigger reports `callees`, `dispatch` and `needs`. Each document reports `calls`, `inactive` and
> `instances`. Each run reports its contexts, its fingerprint and one `symbols` table, and `generated`, `members` and
> `uses` are compact rows. An index outside the table rejects the sidecar. Section 2 of the design note defines them. The depth
> bound is 512, and work per trigger is bounded. **A format 1 sidecar never earns this credit.** Trellis keeps
> reading it for what it supports today.

### 12.3 #1674, incoming calls (slice 4)

> In a credited document, a listed caller is not unproven for a declaration when its direct callee is
> proved to be a closure or function pointer held in a variable of that document, and not an exact function item, and the
> declaration isn't local; or when it
> calls a trait's method and the declaration is proved to be a free function or an inherent method. This changes neither
> `boundHere` nor any graph edge. A declaration that isn't active in the listed analysis, or that is in a file with
> more than one instance, is not `complete`. Nor is one with a call that has no shown row, whatever name the call uses,
> or one that a document without credit imports under another name.

### 12.4 `builds` (slice 4)

> A standalone or Explore incoming-calls answer that is `complete` on producer evidence lists, in
> `completeness.builds`, each analysis it rests on: the analyser, toolchain, triple, `cfg`, and each package's
> targets and features. The list is at most 2,048 encoded bytes, inside #1795's 4,608 for the summary. When it
> doesn't fit, the answer is not `complete`.

### 12.5 #1690 producer calls (slices 4 and 6)

> A format 2 call record supplies its row, whatever symbol the SCIP occurrence at that token has. A record
> whose row is refused, unmatched or cut keeps its target below `complete`. A row on an earlier page of the
> same pinned read counts as shown. A row carries `count`. A `literal` candidate clears only when a record's own
> place is that literal, its target is this declaration, and its row was admitted and shown. `count` is that record's
> own number. An unshown or unrelated record clears nothing.

## 13. Questions for the owner

**None needs an answer before 0.4.**

1. **May we release a new rust-analyzer driver for this?** Asked when slice 2b starts, not now. The prototype needs no
   answer. *Recommended then: yes, if it passed its gate. It hasn't.* Without a change, no Rust answer in this repository can be `complete`.
2. **May `complete` rest on rust-analyzer's own analysis, if the answer says so?** It has `cfg(test)` on everywhere,
   and isn't exactly any Cargo build. It is also a claim about one recorded run
   ([section 5](#5-freshness)). *Recommended: yes.* In a sample of 39,825 calls here, the test and plain builds never
   disagreed. The alternatives are to credit only contexts matched to a real build, to wait, or `rustc`, which checks
   named builds.
3. **Is it acceptable at first that an edit takes `complete` away until the next full run?** It applies to every
   workspace the answer uses, and took about 5 minutes here. *Recommended: yes, and measure it.* The
   alternatives are to keep today's statuses until delta runs are proved safe, or to ship `rustc`, which is its
   own decision.
4. **When an agent keeps only the rows, should the first row say that `complete` is limited to the listed
   analyses?** A
   `"buildScoped":true` marker costs 19 bytes, inside the budgets of #1790 and #1795. It would be on the first
   incoming row only. The full list stays in the header either way. *Recommended: yes.*

The earlier question about `OUT_DIR` is withdrawn: [section 6](#6-the-last-blockers).

## 14. What this changes in the earlier note

- **R1** is no longer a condition for calls: accounting for the calls replaces it. It stays for references.
- **R2** is in scope for calls and settled by section 3.
- **The build order** there is replaced by section 11 for calls.
- **The fallback probe, N(M) and section 4** there concern references and stay as written.
