# Design note: rust-analyzer settles Rust call gaps, calls first (#1789)

**Status:** Proposed, second revision, for design review and owner ratification before any
product code. This is a docs-only change. The amendment texts in
[section 13](#13-draft-amendment-texts) are drafts.

**What it is.** The owner decided on 2026-12-21, on
[#1789](https://github.com/SquashMerge/trellis/issues/1789), to extend the rust-analyzer
approach, calls first, with gaps inside a completed trigger in scope, and to use `rustc` only
as a checker. This note says how "who calls X" becomes `complete` for Rust. For calls it
replaces R1, R2's deferral and the build order in
[the earlier #1789 note](1789-target-scoped-reference-completeness.md), which stays the
design for references.

**What changed in this revision.** The first revision trusted the released driver's `complete`.
[The review](https://github.com/SquashMerge/trellis/pull/1814#issuecomment-7937030139) showed
that this says the walk *finished*, not that every call has a record. This revision needs a
driver change, drops the macro-list rule, and names the one build that was analysed.

## Summary

- **The rule.** A gap is *settled* when the driver has accounted for every call in every macro
  that touches it: each call is recorded with its target, or is known not to be a call to a
  function of this checkout. One call the driver can't place leaves the gap open.
- **It needs a new driver release,** qualified on three targets. The released driver can't
  support a sound rule that helps: without a driver change, no answer in this repository can be
  `complete`.
- **One build.** rust-analyzer analyses one configuration, with `cfg(test)` on. The answer
  names it and claims nothing about any other. A failed run, or a file that belongs to more
  than one crate, settles nothing.
- **Expected result here (simulated):** 6,515 of 8,731 production functions (75%), 17 of the 30
  sampled questions and 8 of the 8 hard2 functions. The three last blockers must be fixed too.
  With any one of them left, the result is 0.
- **After an edit to a Rust file,** answers go back to `textual` or `partial` until the next
  *full* rust-analyzer run finishes. Such a run took about 5 minutes here.
- **`rustc`, held to the same standard,** gives 6,831 functions (78%), 18 questions and 8 hard2
  functions. The gap is small, so yield alone doesn't bring back the question of shipping it.
  [Section 9](#9-the-same-standard-for-rustc) gives the other differences.

## 1. Evidence

### What the numbers are

They come from a **simulation**, and say **"no misses detected by this simulation"**, not "no
false answers". Its inputs are recorded output of the released driver, recorded `rustc` facts, and
an index of this repository. Each function counts as `complete` only when nothing at all would
make its answer `partial`.

**What the simulation leaves out:**

- **The new driver doesn't exist.** I assume that it records each call the released driver
  already resolves, and finishes the 1,272 triggers that stop at depth 16. Any call it can't place
  there would lower the figures.
- **No product code ran.** Admission, paging, cuts, stale evidence and build identity aren't
  exercised.
- **Four of the 37,000 or so listed rows** have no `rustc` outcome to compare with.
- **One revision of one repository.**

The joins are now strict. A `rustc` call is found only by a row at the same token with the same
target, or by a generated row whose trigger, or whose derive's item, holds the call. A renamed
call needs an actual row at its token. Each row is also checked the other way, for a target
`rustc` disagrees with.

### Results

| Every reason counted | Functions (of 8,731) | Sampled 30 | hard2 8 |
|---|---:|---:|---:|
| **This design, all built** | **6,515 (75%)** | **17** | **8** |
| — and both driver workspaces build | 6,639 (76%) | 17 | 8 |
| — with today's binding rules | 5,754 (66%) | 13 | 8 |
| Without #1690 slice 5's rows (they block instead) | 6,500 (74%) | 17 | 8 |
| Without #1690 slices 4 and 5 | 5,157 (59%) | 9 | 3 |
| Without #1813 (not proposed) | 6,579 (75%) | 17 | 8 |
| Any one last blocker left, or the depth limit left at 16 | 0 | 0 | 0 |
| **No driver change** ([section 5](#5-without-a-driver-change)) | **0** | **0** | **0** |
| `rustc` as the producer, same standard | 6,831 (78%) | 18 | 8 |

**Wrong rows: 0. Sites wrongly ruled out: 0. Missed calls: one function,** counted as `complete`
above. It is the review's finding in our own code. `cli_producer_names` is called from a clap
helper attribute at `src/main.rs:524` and `537`. The released driver marks both derives `complete`
with `unrepresentedCalls: 0`, and writes no record of either call. The new driver has to record
them, so this is an acceptance test. The last revision's rule blocked this name for another
reason, so its table didn't show the case.

**What still blocks the sampled questions,** with everything built:

| Reason | Functions | Only reason for | Questions |
|---|---:|---:|---|
| A call site with no proved target | 1,850 | 1,044 | `as_str` ×2, `canonical` ×2, `module`, `code`, `text`, `write`, `new`, `read` |
| The name in an open gap, usually a `macro_rules!` body | 757 | 181 | `row`, `canonical` ×2, `code`, `literal`, `rows`, `new`, `read` |
| A helper string (#1813) | 461 | 64 | `text`, `write`, `new`, `read` |
| A trait-method call in a gap | 116 | 0 | `write` |
| A built-in derive may call it (`clone`, `eq`, `fmt` and so on) | 102 | 73 | None |
| A call whose target has no known declaration | 51 | 0 | None |
| Not defined in the analysed build | 30 | 15 | None |
| A call under another name (`use X as Y`) | 9 | 7 | None |

34,217 of the 34,595 gaps settle. The 378 left are in 52 documents.

## 2. The driver change

### The smallest protocol change

The sidecar goes from format 1 to format 2. The SCIP output doesn't change. Everything below is
new.

**For each trigger, a total and where it went:**

```
"callees": {"total": 9, "recorded": 2, "outside": 5, "value": 1, "open": 1},
"needs": [14],
"loads": [{"path": "src/inner.rs"}, {"outDir": "generated.rs", "sha256": "…"}]
```

- **`total`** counts every call and method call in every expansion the trigger owns. A separate
  pass counts them from syntax alone, before any name is resolved.
- **`recorded`**: calls to a function defined in a document of this run. Each is in `calls`.
- **`outside`**: resolved to exactly one definition in another crate, or to a constructor.
- **`value`**: the callee is a local variable, a parameter or an expression, not a function's name.
  The `functionValues` limit already covers what such a value holds. `(f)(1)` names `f`, so it
  isn't one of these.
- **`open`**: everything else. That means a callee that doesn't resolve, resolves to more than one
  definition, sits in code its `cfg` turns off, or names a function with no source position.
- **`needs`**: the other triggers whose output this one's expansion contains. Today only their
  status is carried, not their counts.
- **`loads`**: each file an `include!` or a macro-written `mod` brought in.

**For each document, the calls themselves:**

```
"calls": [{"trigger": 3, "target": ["src/a.rs", 41, 7, 13], "at": [88, 12, 15], "n": 1}]
```

- **One record per trigger, target and place,** with `n` for repeats. `at` is the source token, or
  `"body"` (written in the macro's definition) or `"generated"`.
- **`target` is where the function's name is defined,** not its SCIP symbol. A library's function and a
  binary's can have one symbol, and so can a function and one nested in another. Two functions
  can't share a position.
- **Every expansion of a token is visited.** The driver starts from the calls in the expansion, so
  `duplicate!(run)` gives two records. The released driver starts from the source token and stops at
  the first match.

**For each document,** `crates`: how many crates it belongs to. **For the run,** `build`:

```
"build": {"ok": true, "toolchain": "1.99.1", "triple": "aarch64-apple-darwin",
  "cfg": ["debug_assertions", "test"], "features": {"trellis": ["test-support"]},
  "targets": 23, "errors": []}
```

- **`ok` is false** after any build-script, proc-macro loading or `cargo metadata` error. Today a
  build-script error is only logged (`main.rs:599–603`).
- **`cfg` and `features` are what was used,** read back from the loaded workspace, not from settings.

**Two behaviours change:**

- **The depth limit** goes from 16 to 512. The limit of 4,096 expansions per trigger stays, and is
  the real bound. `serde_json::json!` handles one token per level, so 16 stops 723 of its uses here.
- **A root that fails to expand** makes the trigger `expandError`. Today it can be dropped while
  another root remains.

**Size.** The sidecar is 104 MiB here, against a bound of 128 MiB. Calls to functions of this
checkout are about 15,300 records, and there are 62,379 triggers, so I expect about 8 MiB more, plus
what the deeper expansions add. If a run goes over, it gives no credit. Qualification must report
the real size.

### What Trellis checks at import

Trellis settles nothing from a run or document that fails one of these:

1. **The run** is a full run, its `build.ok` is true, and its sidecar isn't capped or truncated.
2. **The document's** hash is the captured one, its entry is complete, and `crates` is 1.
3. **The sums.** `total = recorded + outside + value + open`, and the `n` of a trigger's records
   add up to `recorded`.
4. **The closure.** Every trigger in `needs`, followed to the end, exists and passes 3.
5. **The targets.** Each `target` is a function declaration Trellis has at that exact position. If
   not, that trigger is open. A function made by a macro has no such declaration, so it is open too.
6. **The loads.** See [section 6](#6-the-three-last-blockers).

These catch dropped, cut and mismatched records. They can't catch a driver that puts a call in the
wrong class. Qualification and the checker test that.

### Qualification on three targets

For `aarch64-apple-darwin`, `aarch64-unknown-linux-gnu` and `x86_64-unknown-linux-gnu`:

- **The existing equality harness,** with the SCIP output unchanged, byte for byte.
- **Calls against `rustc`,** on the adversarial fixture and on this repository. For each macro
  invocation and target, the number of recorded calls must equal `rustc`'s for the same build. A
  call `rustc` has in a trigger with `open: 0` must be recorded.
- **Each class on its own case:** at least one callee for every reason a call is `open`.
- **Failures:** a failing build script, a proc macro that doesn't load, and a sidecar over its
  bound. Each must give no credit.
- **Cost:** time, peak memory and sidecar size, against the released driver.

## 3. The settlement rule

A Rust `callee` gap G in document D is settled when all of these hold:

1. **D passes** the run and document checks above.
2. **A macro's gap:** some trigger's range contains G. Every trigger that overlaps G, and every
   trigger those need, is `complete` with `open: 0`.
3. **A derive's or helper attribute's gap:** every derive on that item is `complete` with
   `open: 0`, or is a built-in derive of the standard library. A string in a helper attribute has
   its own rule ([section 7](#7-what-the-answer-must-show)).
4. **A built-in attribute's gap:** the attribute is on #1813's list of those that bind no name,
   `cfg` and `cfg_attr` aside.

A `macro_rules!` body is never settled: it may have arms that nothing expanded.

**Why this is enough.** "Who calls X" needs every call to X in G. Each call in G's expansions is
recorded with its target, is known not to be a call to a function here, or keeps G open. Tokens the
macro dropped don't matter, nor do strings it turned into code or tokens it copied: the count starts
from the expanded code, not from the source. Since the *whole* expansion is accounted for, it
doesn't matter which part of G a generated call came from.

**What a settled gap still blocks:**

- **X is a trait method or an `impl Trait` method,** and a recorded call targets another trait
  method with its name.
- **X implements a method that a built-in derive calls** (`clone`, `eq`, `ne`, `cmp`,
  `partial_cmp`, `hash`, `fmt`, `default`). rust-analyzer doesn't expand built-in derives.
- **X's own calls aren't in the answer** ([section 7](#7-what-the-answer-must-show)).

**Uncompiled code stays a gap,** as the owner ruled. A callee under an inactive `cfg` is `open`, whether
the `cfg` is in the gap, around it, or added by a macro. Its call may still be listed, but the
row settles nothing.

## 4. The build in the answer

A `complete` answer that rests on this rule, or on [section 8](#8-ruling-a-call-site-out)'s, names every
build it rests on:

```
completeness.builds: {toolchain:"1.99.1", triple:"aarch64-apple-darwin",
  cfg:["debug_assertions","test"],
  roots:[{root:".", targets:23, features:["trellis/test-support"]},
         {root:"tools/metrics-oracle", targets:1}]}
```

- **One entry per workspace** whose evidence the answer used. This repository has nine that
  count, so shared values are written once. (The target counts above are illustrative.)
- **At most 2,048 bytes.** A `complete` summary has no gap candidates, so there is room within
  #1795's 4,608. **If the list doesn't fit, the answer isn't `complete`.** It never leaves a build out.
- **The note** says: "complete for the builds listed; other features, `cfg` values and platforms
  were not checked".
- **`cfg(test)` is on.** rust-analyzer analyses a library once, as its unit tests see it, never as
  the released build. A `#[cfg(test)]` local that hides a function changes what a call means, and the
  answer is then right for the test build only. The owner accepted that risk if the build is
  named. I looked for it here: of 39,825 calls inside gaps that `rustc` compiled both ways, **none**
  resolves differently.

**Files in more than one crate.** The driver analyses such a file in its first crate only. So the
file settles nothing, and its bindings can't rule a call site out either. Here that is 11 of 832 files,
mostly `tests/support`, and it costs 133 functions and no question. Covering every crate is a
possible later change. It would win back most of them.

**Workspaces that don't build.** `drivers/pyrefly` and `drivers/rust-analyzer` need a `vendor/` tree
that isn't in the checkout, so they get no credit.

## 5. Without a driver change

The most that can be settled soundly from the released sidecar is a gap that holds only
standard-library macros audited to add no call of their own (`assert!`, `format!`, `vec!`,
`matches!` and so on), in the pinned toolchain, with a binding for every name in it.

- **Here that gives 0 `complete` answers.** 17 documents still hold any name.
- **If those 17 didn't exist,** it would give 5,444 functions (62%), 7 questions and 6 hard2
  functions.

I don't recommend building it: the driver change replaces it.

**The macro-list rule (B) is dropped.** #1738's and #1788's lists show how a macro treats string
literals. They don't show that it adds no call, at any version or depth. Its main use was
`serde_json::json!`, which the deeper limit now covers. **Dropping it costs 21 functions and no
question, if the deeper limit works.** If it doesn't, `src/store/semantic_payload.rs` blocks every
answer.

## 6. The three last blockers

| File | Sound general rule | Fix in the file itself | Recommended |
|---|---|---|---|
| `tests/semantic/proptest_native_first.rs`: `concat!` in a `macro_rules!` body | Would need a proof that no caller turns the string into code. Not worth it | Pass `stringify!($test)` and let the function add the prefix: one line | **The file** |
| `tests/fixtures/scip-rust-analyzer-shared-keys/workspace`: `items! { mod inner; }` | `loads` names the file. It settles when that file is a captured document that passes section 2's checks | Add a `[workspace]` table, so the product analyses the fixture | **Both.** The table alone leaves the gap |
| `tests/fixtures/resident-ra/build-inputs/gen`: `include!` from `OUT_DIR` | `loads` gives the file's hash, and its calls are counted like any others | None: the include is what the fixture tests | **The rule** ([question 2](#14-questions-for-the-owner)) |

**`OUT_DIR` is cheap once the driver changes.** rust-analyzer already reads the generated file as
part of the expansion. Its hash is stored with the credit and names the text that was
analysed. A change to a build script or its declared inputs drops the credit, like any other
input. Trellis can't see a change made outside those inputs, which is why it needs the owner's ruling.

**The fixture edits are routine,** but they change the benchmark's own repository. The benchmark
must report the same tasks before and after them, and a new fixture must keep each uncovered shape.

## 7. What the answer must show

Settling a gap removes a warning, so its calls have to appear instead.

- **Calls with a source token** are #1690 slice 4's rows. They are required.
- **Generated calls** are slice 5's rows. Until that lands, a generated call to X keeps X below
  `complete`. That costs 15 functions and no question.
- **Repeated calls.** There is one row per target and exact token, or per target and trigger for
  generated calls. A generated row adds `count`, so three calls from one macro aren't
  shown as one.
- **A recorded call to X with no row.** The answer isn't `complete` if admission refused the call or a
  size cap cut its row. If the row is on an earlier page of the same pinned read (#1700), it
  counts as shown.
- **Helper strings (#1813).** A `literal` candidate stays until the answer has a call recorded *at
  that string*, for the same name. A call to X elsewhere on the item isn't enough.
- **`#[serde(with = "codec")]`** spells no function name. When its derive settles, the calls to
  `codec::serialize` are recorded, so they block or are listed. When it doesn't, #1813's ratified
  limit applies: the answer can be `complete` with `procMacros` in `limits`.
- **Calls under another name.** If a call to X is written as another name (`use X as Y`), X isn't
  `complete`. A `use … X as Y` in a document without credited evidence blocks X too. This costs 7
  functions here. Listing those calls as rows can come later.

**The rest of the product.** Settled gaps leave the inventory before #1795's causes are applied, so a
status can only go up. Explore's `callers` follows the same rule. Outgoing calls, call
graphs and references don't change, and #1793 still withholds Rust reference credit.

**Freshness and cost.**

- **Full runs only, to start with.** A delta run reuses stored output for files it believes
  unaffected (`main.rs:969–1054`), and nothing proves their expansions didn't change.
- **After an edit to any Rust file or build input,** the workspace's credit is dropped. The rows
  stay, with their own freshness. The answer is `textual` or `partial`, as today, and its note says
  "waiting for a full rust-analyzer run". Delta runs keep updating bindings, but restore no credit.
- **The full run** took 305 s and 9.9 GB of memory here, on a busy machine. It runs when the
  checkout has been quiet, under the existing automatic-run settings. **So during active Rust editing,
  an agent will rarely see `complete`.** Inheriting credit through delta runs is the main later
  improvement.
- **Settlement runs at import.** It stores one flag per gap and the names that still block, about 800
  pairs of name and document. The implementation must measure full and warm import, and
  serialized paging.

## 8. Ruling a call site out

A call site spelled like X counts as *unproven* until a binding shows where it goes. Two more
bindings can show that it doesn't go to X. Both need a document that passes section 2's checks,
an active call, and X defined in the analysed build.

- **A local value.** The callee is a plain name, its binding resolves to a variable or closure
  defined in the same document, and X is a function that isn't local. Nested functions, fields,
  parameters, indirect calls and ambiguous definitions stay unproven.
- **A trait's method.** The binding resolves to one trait method, or to one method of an `impl Trait
  for T`, by exact kind and position. X is a free function or an inherent method. Such a call
  can't run X directly, whether through `dyn`, a default body or a blanket `impl`.

This is an exclusion for incoming calls only. It doesn't make the site a call to its target,
adds no graph edge and doesn't count as bound here.

| | Functions | Questions |
|---|---:|---:|
| Both | 6,515 | 17 |
| Local values only | 6,352 | 15 |
| Trait methods only | 5,807 | 14 |
| Neither (today) | 5,754 (66%) | 13 |

**It ships with settlement, not before.** On its own it changes no status here, only the
`unprovenSites` count. The local rule must tell variables from parameters, which SCIP's `local N`
doesn't do. The driver therefore also marks each such call site with its kind.

## 9. The same standard for `rustc`

The same functions, documents and reasons, with `test-support` on for both:

| | rust-analyzer, new driver | `rustc` |
|---|---|---|
| Functions `complete` | 6,515 (75%) | 6,831 (78%) |
| Sampled questions, hard2 | 17 of 30, 8 of 8 | 18 of 30, 8 of 8 |
| Basis of the figure | Estimated: the driver isn't built | Measured by the spike's probe |
| Files in several crates | Settle nothing | Covered: every crate is compiled |
| Library as released, and as tested | Tested only | Both |
| The last blockers | Two file edits, one ruling | None |
| Full run here | 277 s of CPU, 9.9 GB | 103 s of CPU, 4.0 GB, once dependencies are built |
| `complete` again after an edit | After a full run | After recompiling the changed crate and all that use it: 30 s of CPU for the library alone |
| What ships | One pinned driver per target, as now | A compiler plugin that needs unstable compiler internals, matched to each project's toolchain |
| Code that doesn't compile | Still analysed | No facts at all |

**Recommendation: keep rust-analyzer.** Its yield is close, and shipping `rustc` would tie Trellis
to each project's compiler version. But the comparison is closer than it was. While only full runs count,
rust-analyzer loses its speed advantage after an edit. Look at `rustc` again if the new driver
misses its figures by much, or if credit can't be made to survive a delta run.

## 10. Checking it with `rustc`

A checker in `tools/rustc-check/`, built from the spike's probe and never shipped. It must pass
before any status changes.

- **It reads the product.** It runs the built Trellis and pages real `trellis_incoming_calls` and
  Explore answers to the end, at one pin.
- **It compares both ways.** For each `complete` answer and each listed build, every `rustc` call
  must match a row, and every row a `rustc` call. A match needs the same target, build, document
  and token, or the same trigger and `count` for generated calls.
- **It checks the gaps.** Code that no listed build compiled must still be reported.
- **It fails** on a skipped build, a call or row it can't match, a `rustc` outcome it can't join, an
  empty fixture, or fewer `complete` answers than its recorded floor.
- **It is shown able to fail.** Its own test injects each fault and requires a failure: a dropped,
  mistargeted, duplicated or cut row; a wrong build or target scope; stale credit; and each fixture
  case below.

**The adversarial fixture** gains these, from the review:

| Case | What must happen |
|---|---|
| `duplicate!(run)`: one token, two imports called `run` | Both functions list the call |
| `#[cfg(test)] let chosen = \|\| 23;` over a function `chosen` | Settled for the test build, which is named |
| `shared.rs` in a library and a binary | The file settles nothing |
| A derive that calls the expression in its helper attribute | The call is recorded |
| A macro that recurses 20 times | Settled, with its call recorded |
| Trait and inherent methods of one name, both resolution orders, `Trait::m`, `Type::m`, `<T as Trait>::m`, through `Deref` | Each site is ruled out only for functions it can't reach |
| A closure, a nested function, a parameter and a variable holding X | Only the closure and the variable are ruled out, under `functionValues` |

**I compiled these cases and ran the released driver on them.** `rustc` confirms every expected call.
The released driver shows why it can't be used:

- **`duplicate!(run)`** is `complete`. It records the call to `other`, and only an import of `chosen`.
- **The derive's helper call** is in a `complete` trigger, with no record.
- **`shared.rs`** records the library's function. The binary's gets nothing.
- **The `#[cfg(test)]` closure** is what the driver sees. `rustc`'s plain build calls the function at
  the same two places, so an answer that names only the test build is right for that build alone.
- **Closures, parameters and variables** are all `local N`, so SCIP alone can't tell them apart.
- **A nested function has the same symbol** as a function of that name outside it. That is a second reason
  to record positions.
- **Inherent methods** match `rustc` at all three sites. For `Act::act(&b)` and `<Both as Act>::act(&b)`,
  rust-analyzer names the `impl`'s method and `rustc` the trait's. The checker must match those two
  through the `impl`, and an answer for either one stays open.

None of them has been run against the new rule: that needs the new driver.

## 11. Ways to get a false `complete`

| Case | What prevents it |
|---|---|
| A macro copies, drops, renames or invents a token | Calls are counted in the expansion, not in the source |
| The driver misses a call it saw | `total` doesn't add up |
| The driver puts a call in the wrong class | Qualification and the checker; Trellis can't see it |
| A nested or re-emitted macro is incomplete | `needs`, followed to the end |
| Inactive `cfg`, anywhere | `open` |
| A macro arm nothing expanded | `macro_rules!` bodies never settle |
| Two functions with one symbol | Targets are positions |
| A file in several crates, or in none | Settles nothing, and rules nothing out |
| A build script or proc macro failed | No credit for that workspace |
| Stale evidence, or a delta run | No credit |
| The build isn't named, or doesn't fit | Not `complete` |
| Another feature set, platform or build of the same code | **Accepted risk** (owner, 2026-12-21), with the build named |
| `with = "codec"` on a derive that didn't settle | **Ratified limit** (`procMacros`, #1813) |
| Operators, `Drop`, `Deref`, function values, `dyn` | **Existing limits** |

## 12. Slices

| # | Slice | Needs | Done when |
|---|---|---|---|
| 0 | **#1813** and **#1690 slice 4** (already under way) | — | Merged. Slice 4 gives no credit |
| 1 | **The checker** and the fixture | — | It fails on every injected fault and on the released driver's `duplicate!` |
| 2 | **The driver**, format 2 | Question 1 | Qualified on three targets, as in [section 2](#qualification-on-three-targets) |
| 3 | **Read format 2** and pin the driver | 2 | Every import check has a failing test. No answer changes. Import cost reported |
| 4 | **Settlement**, the two exclusions, builds in the answer, renamed calls block | 0, 1, 3 | Every row of section 11; the checker is green on standalone and Explore answers |
| 5 | **The last blockers** | 4, question 2 | No document here holds every name |
| 6 | **Generated rows** (#1690 slice 5) with `count` | 4 | `cli_producer_names` and the serde helpers list their calls. #1690's old C5 credit stays off |

**Benchmark after slice 5,** with the checker green. Before that, no answer here can be
`complete`. Run it on a checkout at rest, and also report how often answers were `complete` after
the agent's own edits. Run it again after slice 6 if a tested answer changes. Slices 3 and 4 need
a database schema bump, and slices 4 and 6 a `toolVersion`. The supervisor assigns the numbers.

## 13. Draft amendment texts

All **proposed**. Each goes in its own file with the slice that builds it.

**What the rulings of 2026-12-21 cover:** calls first; gaps inside a completed trigger in scope;
`complete` per build with the builds listed; uncompiled code stays a gap; `rustc` as a checker only.
**What they don't cover,** so each text below needs its own ratification: replacing C5's clauses,
the two exclusions, renamed calls blocking, `count`, the size of the builds list, and `OUT_DIR`.

### 13.1 #1690's C5, for Rust incoming calls (slice 4)

| C5 clause | Now |
|---|---|
| 1. The document is fully inventoried | **Kept**, plus: full run, `build.ok`, one crate |
| 2. One trigger covers the gap exactly | **Replaced**: a trigger contains it, and all that overlap it pass |
| 3. The expansion finished | **Kept**, for all of `needs` |
| 4. Every descended occurrence is annotated | **Replaced** by the sums over `callees` |
| 5. Nothing unresolved, every record admitted | **Kept**, as `open: 0` and an admitted target for every call record |
| 6. Every invocation is represented | **Kept**, as `open: 0` |
| 7. No skip blocks the region | **Kept**: a located skip in the gap, or an unlocated one in the document, keeps the gap open |
| 8. The references are covered too | **Dropped** for calls. References get no credit, and #1793 stands |

> For a Rust `callee` gap and an incoming-calls answer, a gap is settled when it meets the four
> conditions of the design note's section 3. Any missing, capped, stale, rejected or ambiguous
> evidence leaves it open. Outgoing calls, call graphs and references get no credit.

### 13.2 The resident driver's sidecar, format 2 (slices 2 and 3)

> Each trigger reports `callees`, `needs` and `loads`, each document `calls` and `crates`, and each run
> `build`, as section 2 of the design note defines them. The depth bound is 512. A failed root is
> `expandError`. Trellis refuses a format 1 driver.

### 13.3 #1674, incoming calls (slice 4)

> In a document with settled-grade evidence, a listed caller is not unproven for a declaration when its
> direct callee resolves to a local variable or closure of that document and the declaration is a
> non-local function; or when it resolves exactly to a trait method or a method of a trait `impl` and
> the declaration is a free function or an inherent method. This changes neither `boundHere` nor any
> graph edge. A declaration that the analysed build doesn't define, or that is called under another
> name, is not `complete`.

### 13.4 Per-build `complete` (covered by the ruling; the size rule is new; slice 4)

> A `complete` answer that rests on producer evidence for a gap or an exclusion lists every build
> it rests on in `completeness.builds`, within 2,048 encoded bytes. When they don't fit, the
> answer is not `complete`.

### 13.5 #1690 producer calls (slices 4 and 6)

> A recorded call to the declaration that admission refused, or whose row the answer cut, keeps the
> answer below `complete`. A row on an earlier page of the same pinned read counts as shown. A
> generated row carries `count`. A `literal` candidate of #1813 clears only when the answer has a
> call recorded at that literal for that name.

### 13.6 #1795 ruling 10 (slice 5; needs the owner)

> An `include!` of an `OUT_DIR` path is settled for `complete` when its trigger is settled and the
> run recorded the file's hash. The credit ends when a build input changes.

## 14. Questions for the owner

1. **May we release a new rust-analyzer driver for this?** *Recommended: yes.* The released one can't
   show that no call was missed, and without a change no Rust answer in this repository can be
   `complete`. It needs qualification on three targets.
2. **May code generated by a build script count as checked?** This narrows your ruling 10 on
   #1795. The driver would read the generated file, count its calls and record its hash. Trellis can't
   see that file change on its own. *Recommended: yes, for the named build.* Otherwise one fixture
   holds every answer here below `complete`.
3. **Is it acceptable at first that an edit takes `complete` away until the next full run?**
   That took about 5 minutes here, so an agent that is editing Rust will mostly see `textual`.
   *Recommended: yes, and measure it in the benchmark.* The other choices are to prove that delta runs are safe
   first, which delays everything, or to ship `rustc`.
4. **When an agent keeps only the rows, should the first row also say that `complete` is per
   build?** A `"builds":9` marker costs about 11 bytes. The full list stays in the answer either way.
   *Recommended: yes.*

## 15. What this changes in the earlier note

- **R1** is no longer a condition for calls: the calls accounting replaces it. It stays the
  condition for references.
- **R2** is in scope for calls and settled by section 3.
- **The build order** there is replaced by section 12 for calls.
- **The fallback probe, N(M) and section 4** there concern references and stay as written.
