# rustc-check

Checks Trellis's "who calls X" answers for Rust against what `rustc` compiled (#1789). It is
repository tooling: Trellis never runs it, and it proves nothing about a user's checkout. It
says what the rust-analyzer driver and Trellis get right today on the cases here. A pass means that nothing
changed; it is not the gate for settling macro gaps (see [the last section](#before-settlement-can-switch-on)).

```
rustup component add --toolchain "$(python3 -c 'import tomllib; print(tomllib.load(open("rust-toolchain.toml", "rb"))["toolchain"]["channel"])')" \
  rustc-dev llvm-tools rust-analyzer
cargo build --bin trellis
python3 -I tools/rustc-check/check.py --trellis target/debug/trellis \
  --driver <the pinned trellis-rust-analyzer-driver>
```

`python3 tools/resident-ra/build.py pinned --target <triple>` names the pinned driver's release.
A `trellis` built with `--features test-support` also takes a driver the pin doesn't name. The run
prints the SHA-256 of both binaries, and whether the driver is the pinned one.
`--fixture` checks one fixture, `--probe-target DIR` keeps the probe's build, and `--keep` keeps the
work directory. It exits 0 when the findings are exactly the known ones, 1 when they
differ, and 2 when the run proves nothing.

## What it does

For each workspace in `fixtures/`:

1. It writes the workspace out as a Git checkout. The files here end in `.in`, so Trellis's own index,
   formatter and tests don't take them for code of this repository.
2. It compiles every target with the **probe** (`probe/`), a `rustc` wrapper on the pinned toolchain that
   records each call the compiler resolved, for each build. Each build must be one that `cases.toml` lists:
   its package, crate, root, type, features, `cfg`s, triple and compiler.
3. It checks the probe's calls against `cases.toml`, which is **written by hand** from the
   sources. The two must agree exactly, so an error in either one shows.
4. It indexes the checkout under a home of its own and runs the producer by hand, which Trellis follows
   with one run of the resident driver on the same sources (#1834). Then it reads each case's
   answer from Explore, every page at one pin and with the evidence of that
   run. The run by hand has the same producer and revision, so the evidence must be of one artifact that the
   run by hand didn't import. When no run follows, the check stops and says what `producer status` gives as the
   reason: after 90 seconds in a state that starts no run, and after 10 minutes in any other.
5. It compares calls and rows in both directions, and compares the findings with
   `known.txt`.

Calls are multisets keyed by the function, the build, and the exact place: the call's name token, or the
macro invocation it came from. Nothing joins by line or by overlap.

**Unstable features.** The probe needs `rustc`'s own crates, so its build allows unstable features for the
crate `rustc_check_probe` alone. One fixture crate, `app`, uses unstable macro features. The wrapper allows
them for it by setting `RUSTC_BOOTSTRAP=app` in the one process that compiles it. Code that runs inside that
process sees the variable: `app`'s proc macros, and an `env!` in it. No other crate and no build script does.

## What counts as a call

| The compiler's record | Counted for a function | Counted for a trait's own declaration |
|---|---|---|
| `function`: a named function, also through an inferred `let f = chosen; f()`, a block, a closure's body or a constant | a call | |
| `slot`, resolved: `u.step()`, `Add::add(a, b)`, `<Num as Add>::add(a, b)` | a call of that implementation | `resolved`: a row for it is neither required nor wrong |
| `slot`, open: a generic type or `dyn` | `dispatch`: it could run each implementation | a call |
| `implicit`: an operator, or a desugaring such as `for` | `implicit`, never a call | the same |
| `value`: a function pointer or a closure; `constructor` | nothing | nothing |

An `implicit` use must be in the case, so none goes by unseen. A `complete` answer may lack it under the
limit `implicitCalls` that Trellis states, and that is still listed. A `Deref` that **autoderef** runs and a
**`Drop`** at the end of a scope have no call expression at all. The probe doesn't write them and nothing here checks them;
`implicit/autoderef` and `implicit/drop` only hold that no call is made up for them.

## Findings

Only a `boundHere` row is a proven call. `pointsHere` names the function without proof, so it never
makes up for one.

| Finding | Meaning |
|---|---|
| `missing` | the compiled program calls the function there and the answer lists nothing |
| `reference only` | only a producer reference is there, which isn't a claim that it's a call |
| `use only (<kind>)` | only another use of the function is there (#1966): a `call` that the calls by name leave out, a `reference` or an `import`. It isn't counted, and closes no gap |
| `producer call` | the call is listed as one that rust-analyzer found in a macro (#1690), which proves nothing and isn't counted |
| `wrong producer call` | such a row, where no build makes the call |
| `wrong use in <builds>` | another use says that it is a `call`, and those builds compile the place and don't call the function; `uncheckable use` in code that no build compiled |
| `unbound` | a call is listed there, without a target |
| `unproven` | a call is listed there, and names this function without proof |
| `points elsewhere` | a call is listed there, and names another function. Calls at one place that differ give each of these |
| `1 of 2` | fewer proven rows than the program has calls there |
| `extra` | more proven rows than calls |
| `wrong caller` | a row gives the call to another caller than `cases.toml` does |
| `repeated` | more rows of any kind than calls |
| `another name` | an unproven row whose callee isn't spelled as the function is |
| `builds differ` | builds have different numbers of calls there. A row names no build, so no number of rows can be right for all of them |
| `wrong in <builds>` | a proven row is there, and those builds compile the place and don't call the function; `wrong hint` for an unproven one |
| `uncheckable` | a proven row is in code that no build compiled, so nothing supports the proof; `uncheckable hint` for an unproven one |
| `false complete`, `false listed` | the status rules out something that is there |
| `complete but for <limit>` | the same, excused by a limit the answer states; it is listed so that a promoted answer shows |
| `listed, where it was complete`, `gaps, where it was complete` | an answer that was right and `complete` lost it |

A finding names its line, and its column when the line spells the same text twice.
A finding doesn't depend on the answer's status: a lost call is a finding even when the answer
says `gaps`.

`listed` promises the places that spell the name. Such a place that no row proves must be told of by a
listed caller at that very token or, for generated code, by the `OUT_DIR` include that holds it. A call that a
string names can also be told of by its document as a `literal` candidate, at the line and region of a
string literal that `cases.toml` lists by hand. A name in code can't, whatever the answer calls it.

`known.txt` lists **what the check observes today**. A finding is not in itself a broken promise. Only
`false complete` and `false listed` contradict a status. A reference that claims no call, an alias, a call left unbound and a
gap that `gaps` admits are honest answers with less in them, and some can stay so. A finding that isn't listed fails the
check, and so does a listed one that is gone: **a change that fixes a case removes its line**. Each effect has a line of its
own, so a change that only takes back a false `complete` removes that line and leaves the call's. A line
is never added to make a check pass without saying why in the pull request.
`INVENTORY` in `check.py` holds the number of cases, builds and known findings of each fixture, so a
dropped case or an added line also shows there.

## Every way the evidence can be wrong

Each row is a list of controls in `WRONG`, in `test_compare.py` for the compiler's evidence and the
comparison, and in `test_check.py` for the pages. Each control changes one thing in a run where nothing is
wrong, and the check must then report the finding, or stop with exit code 2 ("stops"). Further tests change every
field that the comparison and the reader read, and require that a wrong value of each shows.

| Way | What is changed, and what shows it |
|---|---|
| **missing** | a row, or one of two (`missing`, `1 of 2`, `reference only`, `use only`, `false complete`); a compiled or a hand-written call, a whole build's seal or rows, a field, a linked definition or file, a call's target or place (stops) |
| **extra** | a row where nothing is called (`wrong in`), in code or a file that no build compiled (`uncheckable`), or of another name (`another name`); another use that says it is a call (`wrong use in`, `uncheckable use`); a compiled call, an unknown field or row type (stops) |
| **duplicated** | a proven or an unproven row (`extra`, `repeated`); a file or definition ID, a ledger, a seal, a hand-written call, a build's identity (stops) |
| **wrong target** | a row for another call (`wrong in`, `wrong hint in`); a compiled call's target, or a second function at the declaration (stops) |
| **wrong build** | a row right in one build only (`wrong in`), one count for builds that differ (`builds differ`); a missing, repeated or unexpected build, or another package, crate, root, feature, `cfg`, triple or compiler (stops) |
| **wrong role** | a test build as the library, another crate type (stops) |
| **wrong class** | an unproven row for a proven one (`unproven`, `unbound`, `points elsewhere`); an operator, value or constructor taken for a call, or a trait's method for its implementation (stops) |
| **wrong file** | other bytes than were compiled, none to compare, a file or place that isn't there or isn't one place (stops) |
| **wrong page** | a row cut, repeated, jumped over or out of order, an early end, counts, reasons or a status that don't follow from the rows (stops) |
| **wrong pin** | another index, other bytes, another producer or run, the batch of the run by hand, two artifacts, evidence carried over from an older run (stops) |
| **missing evidence** | a row that claims a proof without its binding, proof or basis, with one of another run, producer, call, function or other bytes, or with a stale one (stops). The same for a reference. "Every field of a caller row" below has the rest |
| **wrong or absent disclosure** | a status that hides uncompiled code, a dispatch or an operator, a candidate or an include for another place (`false complete`, `false listed`); uncompiled code the case leaves out, compiled code it calls uncompiled (stops) |

## Every step that folds values together

Changing one field at a time doesn't show a step that turns several values into one: the values can differ and
the result look right. Each row is a list of controls in `FOLDS`, in the same two files, where they do differ.

| What is folded | What a control has, and what shows it |
|---|---|
| **counts of several builds, at one place** | two calls and one (`builds differ`); a call and none (`wrong in`) |
| **resolved trait calls of several builds** | one token that is this trait's method in one build and another trait's in the next (`wrong in`); two and one (`builds differ`, `extra`) |
| **relations of one place** | a call in one build, and in another only a call that could run it (`wrong in`, `false complete`) |
| **names that no build holds** | a name that one build leaves out and another compiles, or a macro that a `cfg` can cut in one build only (stops) |
| **loads of one file in a build** | a name that one load leaves out and the other compiles (`wrong in`) |
| **uses of the name in one range** | a compiled use beside a dropped one (stops); a listed one beside an unlisted one (`false listed`) |
| **functions at one declaration** | two in one build, or one in each of two (stops, unless the case says `shares`) |
| **limits of one place** | an entry for one build with a limit and one for another without (stops) |
| **ledgers of one build** | a proc macro's two, with different facts (stops) |
| **a build's `cfg`s, as a set** | a second value for a name that has one (stops) |
| **rows at one place, as counts** | one row for two calls; two rows with different bindings (each is named) |
| **literals of one document, as one candidate** | a literal, and code that spells the name too (`false listed`) |
| **places on one line, as one finding** | either of two calls lost (the column says which) |
| **pages, as the last one's summary** | a status, reasons, counts, gaps, causes, candidates, limits, other uses or a total that another page has otherwise (stops) |
| **causes, as a count for each** | one cause twice (stops) |
| **bases of one page** | a checked and an older one, two with one number, a row with its evidence and one without (stops) |


Paths are folded to the fixture's own names, and the findings to `known.txt`:
two files with one name stop the run, and findings are compared with
their multiplicity. Those have tests of their own. Two folds are deliberate: the number of references at a place is
not compared, and `implicit` doesn't say whether an operator runs the function or only could.

## The status, its reasons and the order of the rows

Each page says how the whole list of calls stands (#1972). The check works that out again from the rows of all pages
and from the causes that the answer gives for its files, so no page can say it otherwise:

| Reason | There when | Status |
|---|---|---|
| `unprovenMentions` | a file's cause is `name`, `alias` or `bounds` | `gaps` |
| `unreadSource` | a file's cause is `unread` or `include` | `gaps` |
| `unprovenSites` | a listed call isn't `boundHere` | `listed` |
| `gapCandidates` | a file's cause is `literal` | `listed` |
| `included`, `macroText` | a file has that cause | `listed` |
| `unverifiedInclude` | `unverifiedIncludes` isn't 0, whatever the files' causes | `listed` |

`gaps` wins over `listed`, and without a reason the status is `complete`. The reasons come in this order, and their numbers
are there only with them. A list can have other reasons too, but not here: the check asks about named functions, at one
pin and without `paths`. `unprovenBindings` must count the unproven calls by what their rows say (#1946), and is left out when
there are none. Every count must be a whole number: `true` isn't 1, and `null` isn't a field left out. A cause that the table doesn't have stops the run.

The rows come in seven groups: proven calls, producer calls, calls that point here, calls without a target, calls that point
elsewhere, producer references, and other uses with imports last. Within a group, the calls that Trellis measured go by role,
nearness to the function's own file, path and position; producer rows by path and position; other uses by role, path and
position. `page.nextOffset` must lead to a row. `truncated` says whether a row of the first six follows,
so it is false on a page that only other uses follow.

Another use (#1966) has no evidence of its own on the page. The check holds it to its file's bytes and to its innermost
caller, and it may not be at a place that is listed already. `maybeCall` is only on a `reference`. The header must
give the number of uses, and may not say that there are too many or older ones. The compiler's record has calls only,
so a `reference` or an `import` can't be wrong here.

## Every field of a caller row

A row's tag is one word for the whole of its binding, so each field that could deny the tag is held to the rest.
A row that disagrees with itself or with its page's evidence stops the run, and so does
a field that isn't here. `FIELDS` in `test_check.py` has a control for each one, by the same name.

| Field | What it must be in a `boundHere` row |
|---|---|
| `bindingMatch` | what the binding makes it: `boundHere` only for a direct binding to the function asked about |
| `boundaryReason` | `none`, as the binding's resolution and dispatch give it |
| `disposition` | the binding's resolution |
| `evidenceTier` | `semantic` |
| `freshness` | `fresh` |
| `historicalFreshness` | `fresh` |
| `staleBecause` | empty |
| `projection` | none: the evidence is of this index |
| `matchedBy` | `name`, the only way there is |
| `targetId` | the function asked about |
| `semanticBasisRef` | the one basis on the page with that number, which is the checked run's |
| `doc` | the page's document that all of the row is in; its bytes are the compiled ones |
| `callId` | the call that the binding and its join name; no row has it twice |
| `calleeRange` | the place compared with `rustc`; it lies in the call, and a join by name has it too |
| `calleeText` | the bytes there |
| `range` | the whole call, as the source says: from the start of its receiver or path to the end of its argument list |
| `lines` | the lines of `range` |
| `inMacro` | `true` when the source has the call in a macro call's arguments, and not there otherwise |
| `inClosure` | `true` when the caller is a closure, and not there otherwise |
| `callerDisplayKey` | the innermost declaration around the call that can run code, of those that Trellis has in that file |
| `ownerSyntaxId` | that declaration's ID |
| `callerRole` | that declaration's role |
| `list` | display only: it describes the caller's own list of calls |
| `binding` | there |
| `binding.callId` | the row's call |
| `binding.provenanceId` | the one proof on the page with that ID: a `semanticReference` in this file and of these bytes, fresh, on the row's basis and from the checked run |
| `binding.resolution` | `resolved`, with a target in the checkout |
| `binding.dispatch` | `direct` or `constructor` |
| `binding.declaredTarget` | there |
| `binding.declaredTarget.kind` | `internal` |
| `binding.declaredTarget.syntaxId` | the function asked about |
| `binding.declaredTarget.document` | the file that declares it, in the same source set |
| `binding.declaredTarget.revisionId` | the checked run's |
| `binding.candidates` | empty |
| `binding.possibleDispatch` | empty |
| `binding.possibleDispatchComplete` | false: no producer claims it |
| `binding.staleTarget` | false |
| `binding.join.status` | `exact` |
| `binding.join.candidateIds` | the row's call and no other |
| `binding.join.diagnostic` | none |
| `binding.join.anchor.kind` | `callee` or `invocation`, the two ways a call is joined |
| `binding.join.anchor.range` | the row's `calleeRange` for the first, its `range` for the second |
| `binding.join.anchor.document` | the row's document |
| `binding.join.anchor.contentHash` | that document's |
| `binding.join.anchor.revisionId` | the checked run's |

The same rules give the other tags: a `pointsHere` row must be a dispatch to this function, and a row without a
binding must be a syntax-only one.

The caller of every listed row is checked twice. No declaration that Trellis has and that can run code may be
nearer to the call than the one named: a function, method, closure, `impl`, type or module, by contract #801, and not
a constant or a variable, whose initializer runs in what is around it. And where the caller isn't simply a function or a
method in no other, `callers` in `cases.toml` says by hand what it is, by kind and range (`wrong caller`). A row with
such a caller and no entry stops the run. So a closure that Trellis lost can't pass its call to the function around it.

A producer call has fewer fields, and each is held to its evidence, its bytes, its caller by the same rules, and
the macro around it. That macro, attribute or derive must be one that the compiler expanded at exactly that place. It is of the one build that rust-analyzer analysed. The row doesn't say so, and the comparison
only asks that some build makes the call. A gap candidate marked `producerCall` must have one on its line.

A producer call that no source text names, because a macro's body or a proc macro wrote it, is at the whole macro,
attribute or derive that expanded, and has no text. The caller of one at an attribute or derive is the item below it.
Such a row stands for every call of the function that the macro makes, so it is compared with the compiled calls at what
expanded, in the file it included, or, for a derive, at a name inside the item, which one of its attributes gave. The
compiler doesn't say which derive took that name, so a row at the wrong derive of the same item isn't noticed.

Not checked: a proof's `derivedFrom`, which names a record of the producer's own artifact, and whether a producer
call that no source text names is `definitionBody` or `generated`: one for the other gives the same findings.

The check reads where a call starts and ends only as the fixtures write calls. Another spelling, such as `m! (x).f()`,
`b"x".f()`, or a comment ending in a full stop right before `f()`, can give the wrong extent. A right row is then refused, so
the run stops and says so.

`rustc`'s record names the function whose body was type-checked, which for a closure is the one around it, so it
can't say who the caller is.

A failed build, or a command or a session that doesn't end, also stops the run. Nothing is skipped.

## Adding a case

Add the code to a fixture and its answer to `cases.toml`; the fields are described at the top of
`fixtures/contexts/cases.toml`. `fixtures/macros` is about what macros do with names,
`fixtures/contexts` about one place that means different things: two builds, two modules, a trait and an
inherent method. A new crate, target or feature set also needs a line under `[contexts]`. Then change
`INVENTORY`.

## Controls for the settlement slices

Two cases guard rules that #1789's design sets for counting a place as settled. Today's answers for them are
`gaps`, so they pass, and they fail as soon as an answer is promoted wrongly:

- `failed-workspace/*`: a build loads a file once, and a second workspace that has it too can't be loaded. The
  one load that was seen must not make the second workspace's function `complete`. The workspace fails for want of one crate,
  and the check requires that very failure. It then compiles a copy that has the crate, which shows that the file
  is the second workspace's too and calls its function.
- `stripped/*`: a `cfg` in a macro's argument, or one that a proc macro writes, takes a call out during
  expansion. The clean expanded code must not count as proof that nothing was lost.

## Limits

- It checks only its fixtures, not a real checkout: there, no hand-written answer would check the probe.
- The calls a function pointer makes are not attributed to a function, as in Trellis (`functionValues`).
- A row doesn't say which build it is for, or which expansion it came from. Where builds differ, the check
  can't say that rows are right, only that they can't be.
- A producer reference is no call claim. The check uses it to name a finding. It checks the reference's
  function and evidence, and not that its place is a use of the function.
- A build's `cfg`s must be the ones the compiler prints, its own (`test`, `proc_macro`, features), and any that
  the compiler prints only when unstable features are allowed. Which of those last ones a build has isn't checked.
- The probe uses the compiler's unstable interface, so a toolchain bump can need a change to it.

## Before settlement can switch on

A green run here compares today's rows with today's list. It can't serve as the gate for promoting an answer.
That gate also needs these, which nothing on the wire shows yet:

- **Identities.** Real rows of the driver's format 2, each with its exact build and normalized expansion. Target,
  build and `count` checked in both directions. An advertised build that nothing matches, an inactive row
  and an unstable seal are refused.
- **Mutations of the real product paths:** a wrong build, a wrong or missing dependency or load edge, an
  ambiguous instance, an origin that a `cfg` stripped, and a full graph, build script output or proc macro that is stale; and invalidation at a pin.
- **Loads.** The driver's own count of loads when an inventory is missing, as opposed to the answer built from it.
- **Freshness.** Build scripts and proc macros that a credited run used were compiled from the checkout's current bytes.
- **Pages.** The real cut by response bytes, and what the last page then says of the whole relation.
- **The pin.** A run at the selected source and producer pin, not only with a driver that an override names.
- **The rust-analyzer-only profile** that an answer advertises, checked against compiler builds matched on their own (#1814).
