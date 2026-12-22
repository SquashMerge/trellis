# Design note: rust-analyzer settles Rust call gaps, calls first (#1789)

**Status:** Proposed, for design review and ratification before any product code. This is a
docs-only change. The amendment texts in [section 11](#11-draft-amendment-texts) are drafts.

**What it is.** The owner decided on 2026-12-21, on
[#1789](https://github.com/SquashMerge/trellis/issues/1789), to extend the rust-analyzer
approach, calls first, with gaps inside a completed trigger in scope, and to use `rustc` only
as a checker. This note says how "who calls X" becomes `complete` for Rust. For calls it
replaces R1, R2's deferral and the build order in
[the earlier #1789 note](1789-target-scoped-reference-completeness.md), which stays the
design for references.

## Summary

- **The rule.** A gap is *settled* when rust-analyzer completely expanded every macro that
  touches it, or when every macro in it is on Trellis's existing list and rust-analyzer
  confirms its identity. A settled gap stops blocking every name. It still blocks a name N
  when a token or literal spelling N has no exact record saying what it calls.
- **No driver change.** The released `ra-driver-fbfc9b88f77b` already writes what the rule
  needs. No release, pin or requalification is needed on any target.
- **Gaps are not the only blocker.** With every gap settled, today's binding rules leave 17 of
  the 30 sampled questions below `complete`. Two binding rules are part of this design.
- **Expected result here:** 14 of the 30 sampled questions, 7 of the 8 hard2 functions, and 6,418 of 8,731
  production functions (74%) fully `complete`, every reason counted.
- **False `complete` answers found:** none among those 6,418, checked against `rustc`. On the adversarial
  fixture one case needs a decision: a call in macro-made code that `cfg` turns off is *listed*
  as a caller ([question 7](#12-questions-for-the-owner)).
- **Three fixture and test files each hold every answer in this repository** until the
  [last-blocker slice](#5-attributes-depth-and-the-last-blockers) lands. Before that slice the
  number of `complete` answers is zero.

## Measurements

Everything below is a simulation of the rule on recorded evidence, not a product run.
Rows "without" a slice block any name whose calls that slice would have listed.

- **Tree:** `48d5e9e1`: 832 Rust documents, 784 of them with gaps, and 34,595 gap regions
  taken from Trellis's own reader.
- **rust-analyzer:** the released driver's SCIP output and sidecar, with `test-support` on, as
  Trellis's own settings derive it from `required-features`.
- **Truth:** the spike's `rustc` probe over all targets, with default features and with
  `test-support`.
- **Questions:** 8,731 production functions; the 30 sampled questions; and the 8 functions of
  the hard2 benchmark tasks.
- **"Complete"** counts every reason an answer could be `partial`: gaps, unproven sites,
  documents the product doesn't emit, and rows that aren't listed yet.
- **Not modelled:** #1810's changes to how literals are read, page size, and freshness. The
  corpus is one revision, all fresh.

| Fully `complete`, every reason counted | Declarations (of 8,731) | Sampled 30 | hard2 8 | False |
|---|---:|---:|---:|---:|
| **This design, all built** | **6,418 (74%)** | **14** | **7** | **0** |
| — with today's binding rules | 5,831 (67%) | 12 | 7 | 2 |
| Without #1690 slice 5 | 6,418 (74%) | 14 | 7 | 0 |
| — with today's binding rules | 5,831 (67%) | 12 | 7 | 2 |
| Without #1813 and slice 5 | 6,433 (74%) | 14 | 7 | 0 |
| — with today's binding rules | 5,837 (67%) | 12 | 7 | 2 |
| Without #1690 slices 4 and 5 | 5,151 (59%) | 7 | 3 | 0 |
| — with today's binding rules | 4,717 (54%) | 6 | 3 | 2 |
| Without #1813, slices 4 and 5 | 5,164 (59%) | 7 | 3 | 0 |
| — with today's binding rules | 4,723 (54%) | 6 | 3 | 2 |
| Without any one of the three last blockers | 0 | 0 | 0 | 0 |

The two false answers under today's binding rules are the `cfg` twins in
[section 3](#3-binding-rules).

**Every row but the last assumes the last-blocker slice and the listing of renamed uses.**

## 1. The settlement rule

### What makes a gap settled

A Rust `callee` gap G of a document D is settled when D's evidence is fresh, D's sidecar entry
is `complete`, G holds no `cfg` or `cfg_attr` attribute, and A or B holds.

**A. Completely expanded.** At least one trigger's range contains G. Every trigger that
overlaps G, whether it contains G or lies inside it, has `expansion: complete` and
`unrepresentedCalls: 0`.

**B. Listed macros, by proved identity.** At least one function-like trigger contains G. Every
trigger that overlaps G, and every macro invoked in G's tokens, resolves by its rust-analyzer
symbol to a macro on the #1738 and #1788 lists, in the crate the list names. G holds no
`include`, `mod` or `macro_rules` token. The expansion's own status doesn't matter.

A `macro_rules!` body is never settled: no trigger contains it.

### What still blocks a name in a settled gap

For a declaration X, let N be its name or a renamed spelling of it (section 3). A settled gap
still blocks X when any of these holds:

1. **A token spelling N has no exact record.** Under A it needs a `uses` record at its range
   with `call: true`. Under B it needs a SCIP occurrence there, and one that resolves to a
   function of this checkout needs a `uses` record with `call: true` too.
2. **A token spelling N resolves to another target under A,** unless the gap also passes B. A
   user macro can put one token in two scopes, and rust-analyzer reports only the first
   ([below](#the-duplicated-token-hole)).
3. **A literal spells N under A,** unless the gap also passes B.
4. **A call record names a function called N that has no known declaration,** or one with more
   than one definition.
5. **A call record targets X but the answer doesn't list it** ([section 4](#4-a-settled-gaps-calls-are-in-the-answer)).
6. **X is a trait or `impl Trait` method, and a call record targets another trait method
   named N.**

Item 1 is what handles dropped tokens. `drop_it!(f(1))` expands completely and calls nothing,
but `f` has no record, so `f` stays blocked.

### What the driver asserts, and what Trellis checks

| The driver asserts | Trellis checks |
|---|---|
| Every nested expansion was requested and finished without an error, a built-in derive, a `cfg_attr` derive, or a depth or size limit (`complete`). | The document's evidence is fresh and its entry isn't capped. |
| How many calls in the expansion have a callee that resolves to nothing (`unrepresentedCalls`). | Every overlapping trigger has 0. A parent doesn't inherit a re-emitted child's count, so checking the containing trigger alone is not enough. |
| Each source token that expands to a call (`uses`), and each call with no source token (`generated`). | Each spelling of N in G has its own record. |

**Why sub-gaps don't need each use placed inside them.** The spike's claim holds, with one
condition. Settlement asks whether a hidden call to X can exist in G. If every trigger
touching G is fully accounted, then so is every part of its expansion, wherever a generated
call came from. That call is anchored to the trigger and listed there. The condition is the
per-name check above: the trigger's record alone says nothing about tokens it dropped or
literals it kept.

**Is R1's accounting record needed? No, for calls.** R1 exists because the sidecar doesn't
report a source name that resolves to nothing. For calls, that case is caught twice: by
`unrepresentedCalls`, and by item 1. Both #1793 counterexamples are about *references*
(a `const`), and references get no credit here.

### The duplicated-token hole

`macro_rules! dup { ($f:ident) => { a::$f() + b::$f() }; }` with `dup!(run)` calls two
functions. rust-analyzer's `get_definitions` returns the first expansion that has a
definition, so the sidecar names only `a::run`. The call to `b::run` is neither listed nor
counted as unrepresented.

Item 2 blocks it. The cost is 30 declarations, no sampled question on its own, and one hard2
function, `source_at` in `src/store.rs`. Three sampled questions (`as_str` twice and `new`) are also
blocked by it, but have other blockers.

**An optional driver change.** If the driver reported every expansion of a token, items 1 and 2
could accept a token whose every use is known not to call X. The simulation then gives 6,667
declarations, 17 of the 30 questions and 8 of the 8 hard2 functions. It needs a new release
and qualification on three targets. This design doesn't depend on it
([question 5](#12-questions-for-the-owner)).

## 2. Ways to get a false `complete`

| Case | What prevents it |
|---|---|
| A macro drops its tokens | Item 1: no record at the token |
| Inactive `cfg` written in a macro's tokens | Such a gap is never settled. rust-analyzer records calls in inactive code as calls, so the sidecar alone can't show the difference |
| Inactive `cfg` added by the macro's own body | The call is **listed** as a producer call, or counted in `unrepresentedCalls` if it resolves to nothing. Nothing is hidden, but the row may be a call the checked build never compiled ([question 7](#12-questions-for-the-owner)) |
| A macro arm never expanded | The `macro_rules!` body is never settled, and it blocks every name it spells |
| A macro body that code nobody compiled could invoke | The same |
| Helper attributes (`#[serde(default = "f")]`) | #1813's ratified rule: the string is a `literal` candidate for the name it spells, so the answer is at best `textual`. Settling the derive doesn't clear it ([section 5](#helper-attributes)). Item 5 blocks X too, until the generated call is listed |
| A helper attribute whose call no text spells (`with = "module"`) | The derive's generated call: item 5, then slice 5's row. Without a complete derive, see [section 5](#helper-attributes) |
| A proc macro that invents or renames a call | A `generated` record. If its target is unknown, `unrepresentedCalls` or item 4 |
| A proc macro in code nobody compiled | **Honest limit**, already listed as `procMacros`, unless the source spells the name |
| `include!` of a captured file | The file is searched as its own document, and its sites are unproven if nothing emitted it |
| `include!` from `OUT_DIR` | Settled only as [section 5](#5-attributes-depth-and-the-last-blockers) says; otherwise an all-name gap, as today |
| A document rust-analyzer didn't emit | Never settled, and its sites are never bound |
| Stale evidence after an edit | Fresh evidence only ([section 7](#7-cost-and-freshness)) |
| Another revision, feature set or platform | The build statement ([section 4](#the-build-statement)). **Accepted risk** (owner, 2026-12-21): a call checked in one build may mean another function in an unchecked one |
| X itself isn't compiled in the checked build | X can't be `complete`: rust-analyzer must hold a definition at X ([section 3](#3-binding-rules)) |
| Trait methods and `dyn` | Item 6, and the `dynamicDispatch` limit |
| A file mounted as two modules | **Honest limit:** rust-analyzer analyses one of them, as it already does for native bindings |
| Operators, `Drop`, `Deref`, `Display` in `format!` | **Existing limit** `implicitCalls` |
| A function value (`let g = f; g()`) | **Existing limit** `functionValues` |
| A capped or truncated sidecar, or one over its byte bound | No credit: the entry is not `complete`, or the document is `bare` |
| `keep!(Present)`, unresolved (#1793) | No record, so item 1 blocks `Present` |
| `format_args!("{Present}")` (#1793) | A `const` is not a call. Calls get no reference credit, and `referenceCoverage` is unchanged |

**On the adversarial fixture.** The spike's fixture, extended with ten cases, has 69 targets.
I ran the released driver on it and judged the rule per name. All-name gaps were set aside,
since they would hide every other result. The regions came from a small scanner, not from Trellis.

- **17 `complete` and correct**, with every call listed. **45 blocked**, both #1793
  counterexamples and the second target of `dup!` among them.
- **5 are held only by all-name gaps**: `include!` of a file that isn't Rust, a literal
  forwarded to `include!`, and `items! { #[path = "x.inc"] mod hidden; }`. The last one expands
  completely with nothing recorded, so a macro-written `mod` must stay an all-name gap unless
  its file is captured and emitted.
- **1 lists a call in inactive code**: `when_extra!(f(1))`, whose body adds
  `#[cfg(feature = "extra")]`.
- **1 is the `procMacros` limit**: an uncompiled proc macro that invents a name.

## 3. Binding rules

A native call site spelled N counts as *unproven* unless a fresh binding shows where it goes.
Today only a direct, constructor or external binding shows that. Two more do. Neither depends
on #1690, so they are the first slice.

**Local rule.** The site's fresh occurrence is a document-local symbol whose definition is in
the same document, and X is not itself a local item. Such a call runs a closure or function
value held in a local variable. The `functionValues` limit already covers a local that holds
X.

- It changes 6,442 distinct sites here. `rustc` names no function of this checkout at any of
  them.

**Dispatch rule.** The site's fresh binding resolves exactly to one function or method D, D is
not X, and X is a free function or a method of an inherent `impl`. Why it can't reach X:

- **D is a trait method** (`x.m()`, `T::m()`, `dyn Trait`). At run time the call runs D's
  default body or an `impl Trait for T` item. X is neither.
- **D is an `impl Trait for T` method,** blanket impls included. The call runs that body.
- **`Deref` and autoref** are resolved before D is chosen. If they lead to an inherent method,
  that method is D.
- **An inherent method with the same name as a trait method.** Rust prefers the inherent one,
  and rust-analyzer reports the one it chose. Trellis already trusts that choice for direct
  bindings.
- **D's body may call X.** That is another site, judged on its own.
- **D is a field, `const`, `static` or parameter.** Excluded: D must be a function or method.
  A field can hold X.
- **X is a trait or `impl Trait` method.** Excluded: the call could dispatch to it.

It changes 404 distinct sites, 132 bound to an `impl Trait` method and 272 to a trait method.
`rustc` names a target at every one, and none is a function the rule rules out (3,487 site and
declaration pairs).

**Checked-build rule.** An answer for X can be `complete` only if rust-analyzer's output holds
a definition at X. Two declarations here have a twin under the opposite `cfg`: `test_flag` in
`src/producer/run.rs` (`test-support`) and `memos` in `src/references/rust.rs` (`test`).
rust-analyzer's build has both on, so every call binds to the active twin. Today's rules would
report the other one `complete` with no callers. The rule costs 22 declarations and no question.

**Documents the product doesn't emit.** #1636 runs rust-analyzer on each nested workspace whose
manifest has a `[workspace]` table. The spike ran a different set by hand, so I counted by the
product's rule, and also ran the released driver on
`drivers/pyrefly` and `drivers/rust-analyzer`, which the product would run.

- **Eight questions had unproven sites under my rules.** All 9 driver documents are emitted.
  But both drivers depend on a `vendor/` tree that isn't in the checkout, so `cargo metadata`
  fails, and 1,197 of their 3,002 call sites have no occurrence.
- **One question** (`write`) is no longer held by the drivers. **Seven still are**: `as_str`
  twice, `module`, `code`, `text`, `new` and `read`. For `module`, one such site is the only
  blocker.
- **Five are also held by true gaps**, documents nothing emits: `build/extractor_inputs.rs`
  (only ever `include!`d), `tests/common/jev_wire.rs` (compiled by no target) and
  `tests/fixtures/rust/open_options.rs`. They are `as_str` twice, `new`, `read` and `write`.
- 40 of the 832 Rust documents are never emitted, nearly all fixtures and templates.

**Renamed uses.** Six functions here are called only, or partly, through `use X as Y`:
`graph_bytes`, `extract`, `valid_path`, `python_identifier`, `cursor_sql` and
`target_callable_sql`. The answer names `aliases` and `reExports` among its `limits`, but only
in `data.completeness.limits`. The first row's marker, which is what agents usually keep,
doesn't. A general limit is weak when Trellis holds the exact binding. Two ways to fix it:

| | Declarations `complete` | Cost |
|---|---:|---|
| Block X when a fresh use of X is spelled otherwise | 6,412 | One lookup by target |
| **List those calls (recommended)** | 6,418 | The same lookup, plus rows |

Listing is recommended. The read also takes fresh call bindings to X whose callee text isn't
N. Producer references already have an index by target. `semantic_call_bindings` doesn't, so
this needs one, or a small table of the renamed calls alone. Those rows are ordinary native or producer rows
with their real `calleeText`. The renamed spelling also joins N in section 1. For documents
without fresh evidence, a `use … X as Y` found in the text blocks X.

### The 18 missed calls

The interim run found 18 functions whose answer would have missed a call:

| Functions | Cause | Decision |
|---|---|---|
| 12 (`serialize_uuid`, `match_limit`, `dependency_limit`, `file_limit`, `class_limit`, `default_depth`, `default_nodes`, `default_calls`, `shared_key`, `shared_text`, `required_nullable` twice) | A serde helper string | **Stopped by this rule.** The sidecar has a generated call for all 12. Item 5 blocks them until #1690 slice 5, which lists the call at its `#[derive]`. #1813's text match is a second, independent guard |
| 6 (named above) | `use X as Y` | **Fixed** by listing renamed uses |

None is left as an accepted limit.

## 4. A settled gap's calls are in the answer

Settling a gap removes a warning, so its calls have to appear instead.

- **Calls with a source token** are #1690 slice 4's producer calls. Without them only
  7 sampled questions are `complete`, so slice 4 is required.
- **Calls with no source token** are slice 5's generated uses. This design doesn't wait for
  it. Until it lands, item 5 blocks X when a `generated` call record targets it. That costs no
  sampled question. Slice 5 turns the block into a row at the trigger. One such row can stand
  for several calls that one trigger generates.

**Paging.** Producer calls now count in the relation. An answer is `complete` only when every
native call and every producer call is on the page, or on earlier pages of a pinned offset
read (#1700). If `producerCalls.omitted` is more than 0 on an unpinned first page, `truncated`
is true and the status is not `complete`. Producer *references* never affect it. A producer
call to X that can't be shown for any other reason keeps X below `complete`.

### The build statement

A `complete` answer that rests on a settled gap, or on the two binding rules, says which
builds were checked:

```
completeness.builds: [{root:".", targets:"all", features:["trellis/test-support"],
  cfg:["debug_assertions","test"], triple:"aarch64-apple-darwin", toolchain:"1.99.1"}]
completeness.buildsOmitted: 0
```

- **Source.** The producer's run record and settings. One entry covers each analysed
  workspace root. Trellis reads `cfg` from the driver's fixed configuration, so slice 4 must
  check that list against a real run.
- **Size.** At most 3 entries and 512 bytes, the checkout root first, with the rest counted in
  `buildsOmitted`. It fits #1795's 4,608-byte summary, because a `complete` summary has no gap
  candidates.
- **The note** ends "complete for the builds listed; other features, `cfg` values and
  platforms were not checked".
- **When an agent keeps only rows** (#1790), the first row's marker gains `"builds":N`, about
  11 bytes, on `complete` lists. An agent then sees that the status is per build and where to
  look. The full list doesn't fit a row.

## 5. Attributes, depth and the last blockers

| Blocker | Cheapest sound option | Effect here | Driver change |
|---|---|---|---|
| **Attributes that bind no name** | A fixed rule, on the list #1813 excepts: built-in attributes, `cfg`, `path`, `test`, and `derive` with built-in derives only. Such a region adds no call to a function of this checkout | These regions stop blocking | No |
| **Helper attributes** (serde, clap): 881 regions | Not settled. #1813's text match stays | Blocks only spelled names | No |
| **Depth limit:** 1,144 invocations, 723 of them `serde_json::json!` | Rule B. A listed macro adds no user call, whatever its depth | `src/store/semantic_payload.rs` stops blocking every name. Raising the limit as well gains no declaration | No |
| **`tests/semantic/proptest_native_first.rs`:** `concat!` in a `macro_rules!` body | Extend #1788's rule: a `concat!` that is a plain expression, not inside another macro's tokens, stays a string | Stops blocking every name | No |
| **`tests/fixtures/resident-ra/build-inputs/gen/src/lib.rs`:** `include!` from `OUT_DIR` | Settle it under rule A. The trigger is complete, so the included text was read and its calls recorded | Stops blocking every name | No. Changes owner ruling 10 of #1795 ([question 2](#12-questions-for-the-owner)) |
| **`tests/fixtures/scip-rust-analyzer-shared-keys/workspace/src/lib.rs`:** `items! { mod inner; }` | Rule A, when the module token resolves to a captured, emitted document. The product never emits this fixture, so it also needs a `[workspace]` table ([question 3](#12-questions-for-the-owner)) | Stops blocking every name | No |

Leaving any one of the last three out gives **zero** `complete` answers in this repository. The
sidecar stays at its present size: 109 MB of the 128 MiB bound with `test-support` on. A larger
depth limit would push it closer, which is another reason to prefer rule B.

### Helper attributes

A helper attribute has no trigger of its own, so rules A and B never settle it. #1813's
`literal` candidate for X stays until the answer lists a producer call to X that a derive or
attribute macro *on the same item* generated. That row needs #1690 slice 5. Before slice 5,
nothing clears the candidate. The figures above never clear it, even with slice 5.

**A call no text spells.** `#[serde(with = "uuid_text")]` in `src/model.rs` calls
`uuid_text::serialize`, and the source never spells `serialize` there.

- **When rust-analyzer lists the generated call,** this design closes the case. Item 5 blocks
  `serialize` before slice 5, and slice 5 lists the call at the derive. This is so for that
  function here. All 783 resolved proc-macro derives in emitted documents expanded completely.
- **When it doesn't** (the derive failed to expand or resolve, the evidence is stale, or the
  document wasn't emitted), nothing names `serialize`. The answer can still say `complete`, and
  only `procMacros` in `limits` hints at the gap. Two derives here failed to resolve. A cheap
  guard is to match an unsettled helper string against the name of X's enclosing module as well
  as X's own ([question 6](#12-questions-for-the-owner)).

## 6. With the rest of the product

- **`textual` (#1795).** Settled gaps leave the inventory first. What remains goes through
  #1795's causes unchanged. A name still blocked in a settled gap is cause `name` or `literal`
  with its candidate row. So an answer can only move up, from `partial` or `textual` to
  `complete`.
- **`unprovenSites`.** Lower, by section 3. `status` keeps its definition.
- **Explore's `callers` section** gets the same rule and the same builds list.
- **Outgoing calls and call graphs** are unchanged. They ask about every name inside a
  declaration, which needs its own rule and measurement.
- **References** are unchanged. #1793 still withholds Rust reference credit.

**What still blocks the sampled questions,** with everything built:

| Reason | Declarations | Only reason for | Sampled questions |
|---|---:|---:|---|
| A name in an unsettled gap, or with no exact record | 1,447 | 788 | `as_str` ×2, `row`, `canonical` ×2, `payload`, `code`, `literal`, `check`, `text`, `rows`, `new`, `read`, `parameters` |
| An unproven call site | 1,395 | 613 | `as_str` ×2, `module`, `code`, `text`, `write`, `new`, `read` |
| A token that may have a second target | 350 | 30 | `as_str` ×2, `new`; and `source_at` in hard2 |
| A helper string (#1813) | 312 | 27 | `text`, `new` |
| A trait-method call in a gap | 116 | 0 | `write` |
| A call record with no known declaration | 51 | 0 | None |
| Not in the checked build | 30 | 22 | None |

These 16 questions are common names. For most of them the answer will be `textual` or
`partial`, and should be. With every gap settled, 22 of the 30 have no unproven site; under
today's binding rules, 13 do.

## 7. Cost and freshness

- **When it runs.** At publication. Admission already holds the validated sidecar in memory, so
  it computes the result there and drops the sidecar.
- **What is stored.** One flag per gap (34,595 here) and a list of words that still block. The
  list is small: 2,551 document and word pairs, about 16 KB of names, plus 120 rows for tokens
  with another target. This needs a database schema bump, and indexes are rebuilt.
- **At read.** The gap reader skips settled gaps and looks N up in the word list. It reads less
  source than today.
- **Import time.** Not measured. The work is one pass over triggers and tokens already in
  memory. Slice 4 must report the full and the warm delta import before and after, against
  #1669's and #1780's figures, and stay within the existing gates.
- **After an edit.** Credit needs evidence at the answer's own revision. Until the automatic
  run catches up, answers fall back to `textual` or `partial`, as they do now for bindings.
  A macro's definition can change how another file expands. So a delta must re-emit every
  document whose *sidecar entry* changes, not only its SCIP output. Slice 4 tests this. If a
  delta can't show it, credit waits for a full run.

## 8. Checking it with `rustc`

- **Where.** `tools/rustc-check/`, built from the spike's probe, never shipped or linked. It
  needs `RUSTC_BOOTSTRAP` and the pinned toolchain.
- **What it compares.** It runs the built Trellis over the fixture and over this repository. For
  every function answered `complete`, it takes `rustc`'s calls to that function in the same
  builds, and looks for each one among the answer's rows.
- **What fails.** Any call `rustc` has and a `complete` answer lacks. Any site the binding rules
  rule out where `rustc` names X. A fixture case marked "must stay open" that comes back
  `complete`. Also a run that finds fewer `complete` answers than its recorded floor, so that
  it can't pass by proving nothing.
- **Shown able to fail.** Its own test turns off one clause at a time (items 1, 2, 5, the
  checked-build rule and renamed uses) and requires a failure each time.
- **How often.** On the fixture, in every PR that touches settlement, binding or the driver. On
  this repository, before a release and whenever the driver pin or `rustc` pin changes.

## 9. Slices

| # | Slice | Depends on | Acceptance | Versions |
|---|---|---|---|---|
| 1 | **Binding rules:** local, dispatch, checked build | None | One test per bullet in section 3, including a field holding X, `dyn`, a blanket impl, an inherent and a trait method with one name, and a `cfg` twin | `toolVersion` |
| 2 | **Renamed uses are listed** | None | `use X as Y`, a re-export, a grouped `use`, and an uncovered document's rename that blocks | `toolVersion`, DB schema |
| 3 | **The `rustc` checker** and the adversarial fixture | None | Fails on each disabled clause | None |
| 4 | **Settlement:** rules A and B, the attribute rule, the word list, producer calls in `status`, the builds list and marker | #1690 slice 4; slices 1 and 3 | Every row of section 2; the fixture; freshness and delta tests; import time reported; checker clean | `toolVersion`, DB schema |
| 5 | **Last blockers:** `concat!`, `OUT_DIR`, macro `mod` | Slice 4; questions 2 and 3 | One test each way per rule; this repository has no document that blocks every name | None |
| 6 | **Generated calls listed** (#1690 slice 5) | #1690 slice 4, #1813 | The 12 serde functions and `uuid_text::serialize` list their derive. A `literal` candidate clears only with a row on the same item | #1690's |

**Re-run the agent benchmark after slice 5.** Before it, no answer in this repository can be
`complete`. Slice 6 changes no sampled question, so the benchmark doesn't need to wait for it.
The supervisor assigns version numbers per merge batch.

## 10. What this changes in the earlier note

- **R1** is no longer a condition for calls. It stays the condition for references.
- **R2** is in scope for calls and settled by section 1.
- **The build order** in the earlier note is replaced by section 9 for calls.
- **The fallback probe, N(M) and section 4** of the earlier note concern references and stay as
  written.

## 11. Draft amendment texts

All **proposed**. Each goes in its own file with the slice that builds it.

### 11.1 #1690 C5, clauses 2 to 5 and 8 (slice 4)

> For a Rust `callee` gap and an incoming-calls answer, C5's clauses 2, 3, 4, 5 and 8 are
> replaced. A gap is settled when the document's extension entry is `complete` and its evidence
> is fresh, and either (A) some trigger contains the gap, and every trigger that overlaps it is
> `complete` with `unrepresentedCalls` 0; or (B) some function-like trigger contains the gap,
> and every overlapping trigger and every macro invoked in its tokens resolves by producer
> symbol to a macro of #1738's and #1788's lists in its listed crate, with no `include`, `mod`
> or `macro_rules` token. A settled gap still counts for a declaration under the per-name
> conditions of the design note's section 1. No reference credit is given or needed. #1793's
> withdrawal of Rust reference credit stands.

### 11.2 #1793, "Rust call-gap credit waits too" (slice 4)

> The ratified replacement this section waits for is the settlement rule of #1789 for calls. It
> does not use R1's accounting. References still wait for R1.

### 11.3 #1674, incoming calls (slices 1, 2 and 4)

> A listed caller is not unproven when its fresh binding is a document-local symbol defined in
> the same document and the declaration is not itself local; or when it resolves exactly to
> another function or method and the declaration is a free function or an inherent method.
> `status` is `complete` only when the producer's output defines the declaration, wherever
> producer evidence contributes. Fresh call bindings to the declaration under another spelling
> are callers of it.

### 11.4 #1690 producer calls, "Completeness" and "Call lists" (slice 4)

> Producer calls are part of the incoming call relation. A producer call left off the answer
> sets `truncated`. A settled gap whose evidence names a call to the declaration that the answer
> doesn't list still counts in `gapDocuments`. A `literal` candidate in a helper attribute (#1813)
> clears for a declaration only when the answer lists a producer call to it that a derive or
> attribute macro on the same item generated. Producer references change nothing.

### 11.5 Per-build `complete` (owner ruling, 2026-12-21; slice 4)

> `complete` may rest on evidence from the builds that were checked. The answer lists them in
> `completeness.builds`: root, targets, features, `cfg` values, triple and toolchain, at most 3
> entries and 512 bytes, with `buildsOmitted`. The first row's `list` marker carries `builds`,
> their number. Code that no listed build compiled stays a gap.

### 11.6 #1788 and #1795 ruling 10 (slice 5)

> A transcriber may invoke the proved built-in `concat!` as an expression outside every other
> macro's tokens. An `include!` of an `OUT_DIR` path whose trigger is `complete` with
> `unrepresentedCalls` 0 is settled for `complete`. A `mod` token in a macro's tokens doesn't
> hold any name when its fresh occurrence resolves to a module defined by a captured document
> with producer evidence.

## 12. Questions for the owner

The rulings of 2026-12-21 don't cover these.

1. **Should renamed calls be listed as callers?** Until now, aliases were a stated limit.
   *Recommended: yes.* The binding is exact, and the alternative is a wrong `complete` or a
   needless block.
2. **May a completely expanded `OUT_DIR` include stop blocking `complete`?** This narrows your
   ruling 10 on #1795. rust-analyzer read the generated file and recorded its calls, but Trellis
   never captured the file, and a later build could write different text. *Recommended: yes,
   for the checked build.* Without it, no answer in this repository is `complete`.
3. **May the uncovered fixtures get a `[workspace]` table?** One of them holds a macro-written
   `mod` in code that no target covers. By your ruling that stays a gap, and here it blocks
   every answer. *Recommended: yes, for that fixture.* The rule stays strict. A user's
   repository with the same shape would still get `textual`.
4. **Is `builds:N` on the first row enough** when an agent keeps only rows? *Recommended: yes.*
   The full list would cost up to 512 bytes on a row.
5. **Release a driver that reports every expansion of a token?** It would add 3 sampled
   questions and the last hard2 function. *Recommended: not now.* Decide after the benchmark.
6. **Should an unsettled helper string also match the name of X's enclosing module?** This
   extends #1813 to `with = "module"`. *Recommended: yes, in slice 4.* Here only the functions
   of one module are affected.
7. **May a settled gap list a call that a macro body puts under an inactive `cfg`?** Your ruling
   keeps uncompiled code a gap. Here the call isn't hidden: the answer shows it, but can't say
   that the checked build skipped it. *Recommended: yes, with the note saying that calls inside
   macros may include inactive `cfg` code.* Removing them needs a driver change. When the `cfg`
   is written in the macro's tokens, the gap stays unsettled, which costs 11 declarations before
   the driver workspaces are counted, and no question.
