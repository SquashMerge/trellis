# Design note: Rust files that several modules load ([#1819](https://github.com/SquashMerge/trellis/issues/1819))

**Status:** On hold. Nothing here is approved, and no product code should be built from it.

**The narrower rule in section 2 is disproved.** Two inline modules in one `lib.rs` can each load `shared.rs` and define their
own `selected`. Both `super` paths then lead to the same file, but the calls differ. So the counts "0 found" lost and 831 gained
are only candidates. See the
[review, with compiled counterexamples](https://github.com/SquashMerge/trellis/pull/1828#issuecomment-7958628427). The text below is unrevised.

**The problem.** rust-analyzer analyses a file once, in the first module that loads it. When
another module loads the same file, two things go wrong:

1. **Calls out of the file.** `super::selected()` in `shared.rs` is bound to `left::selected`.
   Trellis takes that as proof that it isn't `right::selected`, whose callers answer is then
   `complete` with the call missing. This is a wrong answer today.
2. **Calls into the file.** `right::shared::same()` names a symbol nothing defines. Since [#1817](https://github.com/SquashMerge/trellis/issues/1817)
   it stays unresolved, so the answer isn't `complete`. The call still isn't bound.

Both need the same fact: which modules and Cargo targets load each file.

## Recommendation

- **Inventory:** the Cargo target graph in `src/scip_raw/cargo_targets.rs`, extended to keep every
  load, with "unknown" as a value.
- **Block first (one PR), with the narrower rule in section 2:** a use stays unproved only when the
  file's loads could give it different meanings.
- **Bind and narrow second (its own PR):** use the module path to name the file, only where the
  inventory is exact.

## The comparison

Counts are from an index of this repository at `4f3dfad4`. "Lost" means calls that are proved today and
would become unproven.

| Piece | Calls gained | Calls lost |
|---|---:|---:|
| Block, by the simple rule: any `crate` or `super` in the file | 0 | at least 686 |
| Block, by the narrower rule: only where loads differ | 0 | 0 found |
| Bind and narrow | 831 | 0 |

**Are any of the 686 wrong today? I found none: they look right, but Trellis hasn't proved them.** They are in three
files. For each, a script followed every `crate::` and `super::` path from every load, through the files those paths reach.
Each path led to the same file every time, and no file outside that set has an `impl` for a type or trait declared in it.
The script reads text, not the compiler's output, so this is strong evidence and not proof.

**Calls that would be lost for nothing under the simple rule:**

| Call | Bound to today | Loads of the file |
|---|---|---:|
| `crate::child::run_cli_json(` at `tests/support/producer.rs:306` | `tests/support/child.rs` | 6 |
| `crate::child::failure(` at `tests/support/real_producers.rs:184` | `tests/support/child.rs` | 2 |
| `index_workspace_bundle(` at `tests/support/architecture_incremental.rs:235` | `src/indexer.rs` | 2 |
| `create_dir_all(` at `tests/support/producer.rs:46` | the standard library | 6 |

Every test crate that loads `producer.rs` also loads `child.rs` as `crate::child`, so the first call means the same in all six.

**Calls that binding would place:** both are unresolved today, and their symbols match one definition in
`tests/common/graph_fixtures.rs`.

- `syntax_id(publisher.native(), "a")` at `tests/http/browse_http.rs:520`
- `graph_fixtures::calls_of(publisher.native(), "a")` at `tests/mcp/graph_query_store.rs:308`

**The wrong answer itself** is so far known only from the reproduction in #1819. The narrower rule still catches it: `super`
there is `left.rs` in one load and `right.rs` in the other.

## 1. The inventory

| | Cargo target graph | Driver (`instances`, [#1814](https://github.com/SquashMerge/trellis/pull/1814)'s format 2) |
|---|---|---|
| Works with imported SCIP and the stock `rust-analyzer scip` command | Yes | No |
| Available today | Yes, all but the counts | No: needs format 2 and a release |
| Applies `#[path]`, `mod.rs` and `cfg_if!` rules | Yes, from captured source | Yes, from rust-analyzer |
| Sees a `mod` that a macro writes | No | Not for certain (#1814) |
| Sees a workspace that failed to load | Yes, if its manifest was captured | No |
| Same answer in staging, the in-memory join and rejoin | Yes: a function of captured inputs | Only while the sidecar is kept |

**Use the graph as the one source for this block.** #1814 still needs the driver's count for its own
credit rule, because it also counts each expansion of an `include!`. Where both exist and disagree, the
file's loads are unknown.

For each Rust file the graph gives one of:

- **once:** exactly one target reaches it, by exactly one chain of `mod` declarations;
- **several:** the list of `(crate root, module path)`, at most 32, else unknown;
- **unknown:** a package it can't follow exactly, a file nothing reaches, or past the bound.

Loads multiply down the tree: a file below a file that is loaded twice is loaded twice. Counting stops at
the bound, so nested double loads can't grow exponentially.

**A gap to close in the same PR** (found by reading the code). A `mod name;` in a `macro_rules!` body makes a file
uncertain only inside a followed `cfg_if!`. Elsewhere it is ignored, as a known limit. For this rule it must make
the package's loads unknown. So must a module-level call to another crate's macro, which can write a `mod` that no
captured source shows. That second refusal may be costly, so the prototype must count it.

A literal `include!` is already an edge in the graph, and counts as a load.

## 2. The block

**Rule.** In a file whose loads are several or unknown, every use stays unresolved, external ones included, unless the
file *means the same in every load*.

Start with the file and add each file that its `crate` and `super` paths reach, and the modules below it, until
nothing new is added. The file means the same in every load when all of these hold:

1. **Every path leads to one file.** Take the longest part of each `crate::` or `super::` path that names modules, glob
   imports and macro arguments included. From every load it must be the same file. A path to an item, such as
   `super::selected`, leads to the file of `super`, so different parents fail.
2. **No outside `impl`.** In the crates that load it, no other file has an `impl` that names a type or trait
   declared in the set, under an import alias too.
3. **No macro from the loader.** No macro is called by a bare name that the set doesn't define or import, except the
   standard library's, and no loading crate defines a macro with one of those names.
4. **The loads are in one package,** so they share dependencies and edition.

A file with an unknown load fails the rule.

**Condition 2 is needed even with no `crate` or `super`,** and even when the target is in the file itself. My first draft
trusted both. It isn't sound: I ran a version of this with `rustc`, and the two programs called different methods.

```rust
// common/shared.rs
pub struct S;
pub trait Go { fn go(&self); }
impl Go for S { fn go(&self) {} }
pub fn run() { S.go() }          // the trait's method when loaded by a.rs, b.rs's method when loaded by b.rs

// b.rs, which loads shared.rs. a.rs loads it and adds nothing.
impl shared::S { pub fn go(&self) {} }
```

**Why not keep uses whose target is a library that doesn't load the file?** I suggested that on #1817. It isn't
sound:

```rust
// tests/a.rs: `run` is the library's.      // tests/b.rs: `run` is this file's own.
use mylib::run;                             fn run() {}
#[path = "common/shared.rs"] mod shared;    #[path = "common/shared.rs"] mod shared;

// tests/common/shared.rs
use super::*;
pub fn go() { run(); }
```

rust-analyzer reads `shared.rs` for `tests/a.rs` and binds `run` to `mylib::run`. The library doesn't load
`shared.rs`, so the exception would keep that binding, and the callers of `run` in `tests/b.rs` would be
`complete` without this call. A library target is the same for every load only if the path to it is.

**Cost of the simple rule here,** which looks only for a `crate` or `super` in the file, with loads counted by a script:

| | Calls | References |
|---|---:|---:|
| In the 10 files loaded more than once | 1,687 | 6,010 |
| Resolved outside the file and the modules below it | 139 | 755 |
| Unproved under the library exception (not sound) | 25 | 50 |
| Unproved under the simple rule: target in the checkout | 107 | 305 |
| Unproved under the simple rule: external target | 579 | 1,000 |
| **Unproved under the simple rule, both** | **686** | **1,305** |
| **Unproved under the narrower rule** | **0 found** | **0 found** |

External targets cost the most, and they can't be left out: in the example above, `run` could as well come from a
published crate. Most are calls such as `.clone()` or `Vec::new()`, which count against names that already have unproven calls.
The narrower rule keeps all of them here.

**What the counts leave out.** All ten files pass conditions 1 and 2 by script, and their loads are in one package. For condition 3
I found no loader macro in use. The script doesn't count files with *unknown* loads, which fail the rule, so the true cost may be above
zero. The prototype must count those, using the real graph, before the rule is final.

**Cheaper still, but not sound:** checking only condition 1. It gives the same count here and misses the `impl` example.

**Where it applies.** One place, `resolve_targets` in the semantic join, after the target is found, so incoming calls,
Explore, caller graphs and reference coverage follow from it, as in #1817.

- **Staging, the in-memory join and rejoin** compute the graph from the same captured manifests and
  sources. The per-file value is held beside the claims for the length of the import. It doesn't go
  in the claim envelope, so fact digests don't change.
- **Delta copies.** An edit to `left.rs` can change how often `shared.rs` is loaded without touching it. So
  an inherited document whose loads, or whose answer to the rule, differ from the base's is settled again, not copied.

**Contract text (draft),** a new amendment to "Cargo target namespaces":

> A Rust document is *loaded once* when the target graph reaches it from exactly one crate root by exactly one chain
> of module declarations. In any other Rust document, one whose loads can't be determined included, a use is
> resolved, or external, only if the document means the same in every load: the four conditions of this note.
> Otherwise every use there stays `unresolved`, with no target and no candidates.

**Version.** Stored bindings change meaning, so the index needs a new schema number. No tool field changes.

## 3. Binding and narrowing by module path

These are one piece of work: both ask the inventory which file is loaded at `right::shared`.

- **Binding.** The use resolves to the declaration that rust-analyzer defined under the file's other path.
- **Narrowing.** If the use can't be bound, it can still be ruled out for a function in any other file. Today an unresolved
  call counts against every function of its name, in any file or package.

rust-analyzer's own definition of the file's module gives one path, `left/shared/`. The inventory gives the others. A use
of `right/shared/same().` binds to what `left/shared/same().` defines if **all** of these hold:

- the inventory value is *several*, not unknown;
- in that target, only one file is loaded at `right::shared`. Two `cfg`-gated `mod`s of one name give
  two, and then the use stays unresolved;
- the declaration isn't behind a `cfg`, which could differ between targets;
- the rest of the symbol matches exactly one definition. An `impl`'s self type is part of it, and may be spelled another
  way when an alias comes from the loading module. Then nothing matches, and the use stays unresolved.

Narrowing needs only the first two.

**Yield here,** from an index of this repository at `4f3dfad4`. #1817 leaves 834 calls unresolved: 832 into
`tests/common/graph_fixtures.rs` and 2 into `tests/support/socket_tmpdir.rs`.

| | Count |
|---|---:|
| Calls whose symbol matches exactly one definition under the file's other path | 831 of 834 |
| Calls with no definition (a derived `clone`) | 3 |
| References that match in the same way | 1,750 of 1,753 |
| Names these calls hold back | 15 |
| Names with no other unproven call, so freed at once | 8 |

Of the eight, two are also names of production functions, `syntax_id` and `calls_of`. The rest are test helpers. The other seven,
`new`, `open`, `publish`, `bind`, `native`, `syntax_only` and `clone`, have other unproven calls today. They are
freed only as [#1789](https://github.com/SquashMerge/trellis/issues/1789) settles those, so the yield grows with it. The count matches symbols only: it doesn't check the `cfg` or
one-file conditions, which need the inventory.

The checker from [#1816](https://github.com/SquashMerge/trellis/pull/1816) shows the narrowing case: in one workspace, `right::shared::same()` in package `modules` counts against
`same` in package `twice`.

**Cost.** The path rewrite must happen in the same place in staging, the in-memory join and rejoin, and the delta scan must
know the rewritten names. It needs contract text of its own.

**A use inside the file** (part 1) can't be bound to every target: a call binding has one target. Listing it for each
is a change of record shape, and isn't proposed.

## 4. Tests

- The two answers in #1819's table, without macros, in incoming calls, Explore and caller graphs.
- A shared file whose paths lead to the same files keeps its bindings. One with `use super::*` whose first loader
  reaches a library loses them, and so does one whose loader adds an `impl`.
- A file below a file loaded twice; a package the graph can't follow; a macro-written `mod`.
- Staged and in-memory joins agree, and a delta that adds a second load equals a full import.
- The same cases in the #1816 checker, once it lands.

## 5. Questions for review

1. Are the four conditions enough? Is there another way for a loader to change what a shared file means?
2. Is it worth building the block now? It fixes a wrong `complete`, but I know of no real case in this repository.
3. Should binding and narrowing wait for the block? I recommend yes. If the block is deferred, they could go first:
   they need the inventory, not the block, and they give the 831 calls.
