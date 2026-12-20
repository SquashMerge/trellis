# Design note: target-scoped reference completeness (#1789)

**Status:** Proposed, for design review before any code (owner rule, 2026-12-19: soundness
work gets a reviewed design note first). No product code and no contract text are in this
change. The draft amendment is in [section 11](#11-contract); it is written into
`docs/amendments/` with the build, after this note is reviewed.

**Revision history.**

- **This revision** answers Prime's HOLD on §2.6 at `ce5d07e9`, under the owner's ruling of
  2026-12-19: **sound only**.
  - Any checked-in `.cargo/config*` falls back.
  - Producer coverage falls back.
  - Unknown packages stay relevant, with no blanket exclusion.
  - The configuration outside the checkout is an express limit.
  - The note now says plainly that this repository, like any checkout with build-time-fetched
    vendor directories, keeps #1688's behaviour.
- **Section 2.6 itself** came in the previous revision, at the coordinator's direction. It
  proves an unread or unproven input irrelevant to M when no Cargo target links both that
  input's target and M's.

It also keeps the answers to Prime's two earlier design HOLDs, at `64b8e626` and `29c7e52c`.
Where a boundary was open, those answers take the simplest sound rule, which is to fall
back:

- **Alias inventory.**
  - It is built from the whole checkout, independently of M, S and #1684's gap credit.
  - It reads every alias-capable input from pinned snapshot bytes. An input it can't read
    that way opens the name set.
  - An unreadable input is ruled irrelevant only by the Cargo target-linkage proof of
    section 2.6, never by a missing declared edge.
  - Keyword sources such as `extern crate self as public_api` are resolved.

  See [section 2.2](#22-the-alias-inventory-and-its-closure).
- **Macro definitions.** They are followed through chains wherever they are defined, with a
  bound. A chain's summary carries the globs, keyword-only paths and reach sites the chain can
  produce, not only its identifiers. Anything past the bound is untrusted
  ([section 2.3](#23-macro-definition-chains)).
- **Measured sites.** They are judged by their recorded kind and full path, which the core
  must retain for each unproven candidate, since an ordinal alone doesn't recover it. Sites
  already mapped to M stay as #1688 counts them. A missing witness falls back
  ([section 4](#4-measured-unproven-sites)).

**Depends on #1788.** Its design note, `docs/design/1788-inert-macro-literals.md` on branch
`design/1788-inert-macros`, has no pull request yet. It decides which literals in local and
ecosystem macros stop counting. This note reuses that literal classification unchanged (see
[section 3](#3-the-probe-over-uncovered-text)), so the literal rules land in one place for
calls and references. That a literal is inert does not prove that a macro's expansion creates
no binding. The macro rules in section 2.3 decide that separately.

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
the set can't be bounded or its inputs can't be read.

## Decisions proposed

1. **Inbound gaps are target-scoped.** An uncovered region of a searched document counts only
   when the [reference probe](#3-the-probe-over-uncovered-text) finds something in it that
   could reach M: a name in the target's name set N(M), or one of a few name-free shapes.
2. **N(M) is closed under every renaming the resolver and the producer follow.**
   - **What it covers:** declared names, module and crate names, macro names, names declared
     inside M's own opaque text or placed in M by macro chains, and every alias chain, with no
     edge limit.
   - **Where the aliases come from:** an inventory of the whole checkout, independent of M, of
     S and of producer gap credit.
   - **When it gives up:** if N(M) can't be bounded, or an alias-capable input has no proved
     pinned bytes, the answer falls back to #1688's behaviour ([section 2](#2-the-targets-names-nm)).
     The exception is an input that the Cargo target graph proves irrelevant to M: no target
     links both its target and M's ([section 2.6](#26-irrelevance-by-cargo-target-linkage)).
3. **Two probe modes per document.** **Path mode** applies where no producer covers the
   document, so its only possible sites are native `references:v2` sites, which are always
   paths. **Occurrence mode** applies where a producer covers it, so any identifier could be a
   site ([section 1](#1-what-a-hidden-site-must-spell)).
4. **Inbound unproven candidates are target-scoped, by each site's recorded kind and full
   path.**
   - Sites already mapped to M are never dropped.
   - Reach sites are judged by the file they reach.
   - A site whose kind or path isn't available stays unproven.
   - This narrows #1688's membership of unknown sites, so it needs owner approval
     ([section 4](#4-measured-unproven-sites)).
5. **Outbound relations, other languages and unread sources are unchanged**
   ([sections 6](#6-outbound-relations-unchanged) and [7](#7-non-rust-documents-and-whole-document-causes)).
6. **An option for the owner, V:** a name counts only where its item's effective visibility
   lets it be named. It rests on the checkout compiling, as #1210 and #1223 already do. It is
   the biggest precision lever in occurrence mode ([section 2.5](#25-option-v-visibility)).
7. **No output shape changes, and `toolVersion` is unchanged.** Only which documents and sites
   are counted changes, and the `note` text when the probe falls back.

## 1. What a hidden site must spell

### Sites in the relation

A Rust site of the file-level relation is one of these:

- **A native `references:v2` site.** Native extraction records:
  - `use` leaves (`import`), each with its full resolved path, while the recorded range covers
    only the leaf;
  - qualified paths (`scoped_identifier`, `scoped_type_identifier`);
  - #1271 reach sites: `#[path]` modules, `include!`, and Cargo path dependencies, which have
    a zero-length range.

  An unqualified identifier outside a `use` is never a native site: the `use` that brought it
  in is the site.
- **A #1684 producer reference.** It can sit at any occurrence. The installed index's
  rust-analyzer sites include bare names such as `IndexPin` (a type) and `diagnostic` (a
  method call), so fields, methods and variants count too.

### The covering claim

Take a site in a searched document S whose resolution, by either evidence source, reaches a
file in M. Then at least one of these holds:

- **A segment names something in M.** Some segment of its full path, or for a producer site
  the occurrence itself, spells a name in N(M). Resolution reaches M at the first segment whose
  binding is an item or module of M. That segment spells one of these:
  - the binding's declared name;
  - an alias of it, introduced by `as` anywhere in the checkout (keyword sources such as
    `extern crate self as public_api` included);
  - a name that a macro chain spells.

  Globs and re-exports without `as` keep the name.
- **It is name-free.** It is a glob (`…::*`), a path made only of keywords (`super`, `self`,
  `crate`, `$crate`, `Self`), a bare `Self`, or a tuple-field access (`.0`).
- **It is a reach site** to a file of M. It is judged by the file it reaches, never by a name.

The rest of the design makes each of these checkable over text that was never measured, and
falls back where it can't.

### Two probe modes

| Mode | Applies to a document when | A name counts where |
| --- | --- | --- |
| **Path** | Its language has no selected producer at the answer's basis, or the producer has no requested, selected, `complete` or `partial` coverage tuple for it. Then no producer site can exist there, so its sites are native, and native sites are paths. | Next to `::`, inside a `use` or `extern crate` run, or anywhere inside a user macro, a non-inert attribute or a `macro_rules!` body (a macro can paste any token into a path) |
| **Occurrence** | A producer covers the document, including a historical projection (#620). | Anywhere outside comments and skipped literals |

#1684's settlement runs first, unchanged. A native gap that a fresh, exact producer region
proves is already discharged, and the probe never sees it. The settlement discharges gaps
only. It supplies no alias or macro inventory, so section 2 still reads the text of
discharged regions.

## 2. The target's names N(M)

N(M) is computed once per answer, from the admitted snapshot at the answer's pin. For a
directory or app target, it is the union over M's files.

### 2.1 What goes in

| Source | Names added |
| --- | --- |
| **Declarations** | Every native declaration owned by a document of M that another file can name: modules, types, traits, functions, methods, constants and statics, fields and variants, type aliases. Parameters, type parameters, local variables and anonymous functions are left out, since another file can't name them. |
| **Module names** | The `mod` item names that bind each file module of M, taken from the resolver's module tree. That includes `#[path]` modules, whose name need not be the file stem. The file stem is always added. |
| **Unbound modules** | When a file module of M has no proved `mod` binding, its `mod` item may be hidden in an opaque region (`cfg_if! { … mod imp; }`) or in a macro body. Then every identifier after a `mod` token in any uncovered region or macro body of the checkout is added. |
| **Crate names** | For a crate root in M: the package name with `-` as `_`, the `[lib] name`, and every dependency key that renames the package in a member manifest. `extern crate self as …` and other keyword-sourced aliases come from the closure ([section 2.2](#22-the-alias-inventory-and-its-closure)). |
| **Macros** | Every `macro_rules!` and `macro` name defined in M's text, and every `#[proc_macro_derive(Name)]`, `#[proc_macro]` and `#[proc_macro_attribute]` name in M. |
| **M's opaque text** | Every identifier in M's own uncovered regions, including regions a producer proved. Items that `thread_local!`, `cfg_if!`, `bitflags!`-style or user macros declare there are spelled only there. |
| **Items placed in M by macros** | For each checkout macro invoked in item position in M (module, impl or trait level): the identifiers in its whole definition chain ([section 2.3](#23-macro-definition-chains)). An untrusted chain opens N(M). |
| **Included text** | For an `include!` in M that #1738's rules prove: every identifier in the included text, and its own includes, followed the same way. Otherwise, N(M) is open. |

### 2.2 The alias inventory and its closure

#### The inventory

The inventory holds every alias in the checkout. It is built **independently of M, of S and
of #1684's credit**, because an intervening facade outside M and S can introduce the only
spelling a consumer uses.

**Every input is read from pinned snapshot bytes.** That means the captured source bytes
(`document_versions.source_bytes`) of a selected, captured Rust document of the answer's
revision, through the same admitted read as #1674's region reader. A spelling or witness that
isn't available at the pin is never treated as absence. The inputs are:

- **The whole pinned text of every selected Rust document**, scanned once with #1738's token
  scanner (comments and skipped literals blanked).
  - This one pass reads measured and unmeasured aliases alike: every `use … as` (grouped trees
    included), every `extern crate … as` (`self` included), and every `type A = …` with its
    right-hand side.
  - It also reads every token run that could form one inside a macro invocation or definition,
    and every macro definition body ([section 2.3](#23-macro-definition-chains)).
  - The resolver's import table can't replace it. It doesn't keep the source of an
    `extern crate` binding or a type alias's right side, so it would miss
    `extern crate self as public_api;`.
  - Regions a producer proved are read like any others.
- **Included text**, followed through its own includes, only where #1738's lookup proves it.
  That needs a selected, captured document of the same language and source set at the
  included path, whose pinned bytes are read the same way.

  A fragment that isn't such a document, such as a facade's `include!("names.inc")` holding
  `pub use crate::provider::Original as Renamed;`, has no proved bytes. Its `include!` is an
  incomplete input, and the answer falls back. Reading non-document fragments would need a new
  pinned byte source, which is out of scope.

The inventory depends only on the pin, so the architecture core computes it once per pin,
memoized beside the reference base. Each answer then runs only its own closure.

#### Incomplete inputs

The inventory is incomplete when any input that could hold an alias has no proved pinned
bytes, or can't be proved:

- an unread document (`oversized`, `notUtf8`, `nonRegular`);
- an `include!` that #1738's rules don't prove: a computed path such as `OUT_DIR`, a `..`
  segment, a target outside the checkout or not captured, a target that isn't a selected
  document of the same language and source set, or a spent include budget;
- an invocation of a checkout proc macro, or of a checkout macro whose chain is untrusted
  ([section 2.3](#23-macro-definition-chains)), since either could emit a `use … as`. An
  external macro that emits an alias spelled nowhere in the checkout is
  [question 3](#12-questions-for-the-owner-and-supervisor).
- a hidden alias whose right side is a metavariable (`Original as $n`).

**An incomplete input opens N(M), unless the Cargo target graph proves it irrelevant to M**
([section 2.6](#26-irrelevance-by-cargo-target-linkage)). A missing declared dependency edge
is never that proof. A Cargo package's binary target links its own library with no declared
dependency, so a binary-side facade can alias a library item. The proof uses the whole target
graph, implicit same-package linkage included, and falls back whenever that graph is
incomplete.

#### Closure rules

| Rule | When | Adds |
| --- | --- | --- |
| **Imports** | `use P as A` or `pub use P as A`, at any visibility, where a segment of P is in N(M) | A |
| **Keyword sources** | An alias whose source ends in a keyword: `extern crate self as A`, `use x::{self as A}`, `use super::{self as A}`, `$crate` forms. The keyword resolves to the module it names: the crate root, the group's prefix module, the parent. | A, when that module is a file module of M or can't be resolved |
| **Extern crates** | `extern crate c as A`, where c is in N(M) | A |
| **Type aliases** | `type A = T`, where T spells a name in N(M) | A, for `Self` ([section 3](#3-the-probe-over-uncovered-text)) and for producers that resolve through an alias |
| **Hidden aliases** | In uncovered text, included text or a macro body: an `X as A` run inside a `use` or `extern crate` run, or anywhere inside a user macro invocation or definition, where X is in N(M). `as` inside a proved known macro is a cast or a qualified path, and adds nothing. | A |
| **Metavariable source** | `$p as A` | A |

#### Computing it

The closure is a **worklist**. The inventory indexes alias pairs by source name. Each name
enters the worklist once, and each pair is examined once, so a long flat chain costs its length
and no more. The closure has **no edge limit**: `references:v2` follows four import edges,
but a producer follows any number, and the closure has to cover both. Counts and retained
bytes are both charged ([section 8](#8-bounds)).

**Cost of conservatism.** Without section 2.6, one unread document, unproved `include!` or
untrusted macro anywhere in the revision would open N(M) for every target. This repository
has such inputs, all in fixture packages: the `OUT_DIR` include in
`tests/fixtures/resident-ra/build-inputs/gen`, and the proc-macro crates
`tests/fixtures/resident-ra/build-inputs/pm` and `tests/fixtures/resident-ra/expansions/macros`.
[Section 9](#9-expected-effect) re-estimates how often the fallback still fires once section
2.6 applies.

### 2.3 Macro definition chains

A macro invocation may reach a spelling only through other macros. For example, `relay!{}`'s
body invokes `leaf!{}`, and only `leaf!`'s body spells `$crate::provider::Original`. Both
definitions may be outside S, and the same pattern can place an item in M. So each checkout
macro name gets a **chain summary**:

- **The identifiers of every checkout definition of that name.** `macro_rules!` and `macro`
  definitions are matched by name. All same-named definitions are taken, since the summary
  doesn't resolve textual or path scoping.
- **The summaries of every macro those bodies invoke**, at any nesting depth: by bare name,
  `$crate::name!` or `path::name!`, and macros that a body itself defines.
- **The aliases and `mod` names in those bodies**, which go to the inventory.
- **The name-free and reach shapes the chain can produce,** as flags. These are what
  [section 3](#3-the-probe-over-uncovered-text) counts without a name:
  - a glob (`::*`, or a `*` in a `use` run);
  - a path of keywords only;
  - `Self`;
  - a tuple-field access;
  - a kept literal (#1738 and #1788);
  - a reach: an `include!` or a `#[path]` attribute, with its literal or the fact that it is
    computed.

  For example, `relay!{}` → `leaf!{}` → `use super::*;` in a child module reaches the parent
  file without spelling any of its names. The glob flag carries that.

Summaries form a graph, which may have cycles, and are computed by a fixpoint over it. A
caller's identifiers and flags are the union of its own and those of every summary it
reaches. Identifiers depend on nothing but the pin, so the core computes them once per pin,
beside the inventory. Each answer then tests a summary against N(M). A summary is
**untrusted** when its chain:

- invokes a macro through a metavariable (`$m!`) or a path the scan can't read;
- invokes a checkout proc macro, or an external macro that #1738 and #1788 don't prove;
- uses `paste!`, `concat_idents!` or `${concat(…)}`;
- runs past the bounds in [section 8](#8-bounds).

An invocation with an untrusted summary counts for every target. One in item position in M
opens N(M). So does one in item position in M whose summary carries a glob, a reach or a kept
literal, since included or glob-imported text could place items in M under names nothing
spells. A macro with no checkout definition is judged by #1738 and #1788 alone; an
external macro that hard-codes a name with no spelling in the checkout is
[question 3](#12-questions-for-the-owner-and-supervisor).

### 2.4 When N(M) is open

N(M) can't be bounded when M declares names that no text spells, or when the inventory is
incomplete. Then the answer falls back to #1688's rules: every
uncovered region in S counts, and every residual site is unproven. Its `gapDocuments`,
`unprovenSites` and `status` equal #1688's at the same pin, and the `note` says why. N(M) is
open when:

- M uses `paste!`, `concat_idents!` or `${concat(…)}`, or a macro it invokes in item position
  has an untrusted chain.
- M has a `#[derive]` that isn't on a closed list of derives that add no nameable item: the
  std derives (`Debug`, `Clone`, `Copy`, `PartialEq`, `Eq`, `PartialOrd`, `Ord`, `Hash`,
  `Default`), serde `Serialize` and `Deserialize`, clap `Parser`, `Args`, `Subcommand` and
  `ValueEnum`, and thiserror `Error`. A derive such as `Builder` declares `FooBuilder` in M,
  which nothing spells.
- M has an attribute macro outside the built-in inert list (`#[cfg]`, `#[test]`, `#[allow]`
  and the rest of the rules.md list), and outside the proved `#[tokio::main]`,
  `#[tokio::test]` and `#[async_trait]`.
- M invokes, in item position, a macro with no checkout definition other than
  `thread_local!`.
- M has an `include!` that #1738's rules don't prove.
- The inventory has an incomplete input
  ([section 2.2](#22-the-alias-inventory-and-its-closure)) that the Cargo target graph doesn't
  prove irrelevant to M ([section 2.6](#26-irrelevance-by-cargo-target-linkage)).
- A budget in [section 8](#8-bounds) is spent.

**To check at build time:** whether rust-analyzer resolves a call of a derived trait method
(`x.clone()` on a type that derives `Clone`) to the trait's declaration or to the deriving
file. If it resolves to the deriving file, each closed-list derive also adds its trait's method
names (`clone`, `fmt`, `eq`, `hash`, `serialize`, …) to N(M). A fixture decides this before
the closed list ships.

### 2.5 Option V: visibility

On a checkout that compiles, an item of M can be named only where its **effective
visibility** allows. Option V narrows the probe to match, counting each name of M only in
documents where its item could be named. Effective visibility isn't the `pub` token alone:

- **Trait items** take their trait's visibility. A public trait's method has no `pub` but can
  be called anywhere the trait is visible.
- **Enum variants and their fields** take the enum's visibility.
- **Trait-impl items** take the trait's visibility, or the type's, whichever is broader.
- **Inherent-impl items and struct fields** take their own modifier.
- **Private** means M's own module subtree: the file module, its inline modules, and its
  descendant file modules as the resolver's module tree proves them.
- **Restricted** (`pub(super)`, `pub(in path)`) follows #1209.
- **`pub(crate)`** means its own crate. **`pub`** means everywhere.

V falls back to the broad test, counting the name everywhere, in each of these cases:

- the visibility proof isn't available: a name from M's opaque text, a macro chain or an
  alias, a container the declarations don't show, a modifier the walk doesn't read;
- the document's module parent isn't proved.

V is the largest precision gain in occurrence mode, because common field and method names
(`path`, `name`, `kind`, `id`) are what match there ([section 9](#9-expected-effect)). It rests
on the same assumption as the #1210 and #1223 rulings ("on a checkout that compiles"), and
also needs the effective-visibility rules above. That is why it is a separate owner decision.
Without V, the design is sound for non-compiling code too.

### 2.6 Irrelevance by Cargo target linkage

Without this proof, any single incomplete input anywhere sends every answer back to #1688.
This section rules an input out only on a pinned, positive proof that it is separated from M
in the compilation scope. It uses a conservative upper bound on linkage and membership, so
it helps only where that bound is complete ([below](#where-it-falls-back-plainly)). Elsewhere
the answer keeps #1688's behaviour.

#### Why linkage is the right test

An incomplete input I can matter to M only through a site in some target U. There are three
ways:

- **An alias in I's target names M.** That needs I's target to link M's crate.
- **A macro defined in I's target is invoked in U and expands to a path into M.** That needs U
  to link both I's target and M's crate. A `macro_rules!` body resolves its item paths at the
  call site, so I's own target needn't link M.
- **Text included into, or generated by a proc macro from, I's target** reaches U the same
  way.

So I is irrelevant to M exactly when **no target links both a target containing I and a target
containing a file of M**. Here "links" is reflexive and transitive: every target links itself.

#### The target graph, at the pin

The nodes are the Cargo targets of every retained `Cargo.toml`, read from that manifest with
Cargo's target rules, the way `src/scip_raw/cargo_targets.rs` reads them (#394): every
package's lib, bins, examples, tests, benches and build script. A package's targets come
from its own manifest, so they don't depend on proving its workspace. Workspace inheritance
uses the rules.md proofs: #772 members, #1265 member packages, and #1569 nested roots and
cross-workspace dependencies. Nothing runs `cargo metadata`. Every real linkage is an edge,
over-approximated wherever Cargo's choice depends on something not read:

- **Implicit same-package linkage:** each bin, example, test and bench links its package's
  lib.
- **Declared dependencies:** normal, dev and build dependencies, including target-specific
  (`[target.'cfg(…)'.dependencies]`), optional and feature-gated ones, and renamed ones
  (`package = …`). Each links **every** target of the depending package to the dependency's
  lib. Features and `cfg` are never resolved: an edge that might exist is an edge. So a
  feature-gated dependency needs no resolving.
- **Workspace inheritance:** `workspace = true` entries, inherited from the
  `[workspace.dependencies]` of the workspace root that #772 or #1569 proves for the package.
  An entry whose root isn't proved is an unknown edge (below).
- **Path, workspace and patch members:** a `path` dependency, and `[patch]` and `[replace]`
  entries in a captured root manifest. A patch links every target depending on the patched
  name to the patch's lib.
- **The build script:** a `build.rs` target links its build dependencies. Its generated output
  reaches the package's targets only through `include!`, and an unproved `include!` is already
  an incomplete input of the including target.

#### Which targets contain a document

A document belongs to every target whose crate root reaches it through `mod` (with `#[path]`)
or a literal `include!`. That is the reach #394 reads, keeping the **set** of targets instead
of collapsing it to one. A document reached through a construct the reader can't follow
exactly has an unknown membership. This applies both to M's files and to every incomplete
input.

#### Unknown packages and edges stay relevant

Some packages and edges can't be read:

- a retained `Cargo.toml` that didn't parse;
- a `path` dependency naming a directory with no captured manifest, such as a git-ignored
  `vendor/` that is fetched at build time;
- an inherited entry whose workspace root isn't proved;
- a package containing an incomplete input of its own (an unproved `include!`, say).

Each of these is an **unknown package** that links every target. Every target that links an
unknown package therefore links everything. Unknowns are never excluded:

- **A missing file proves nothing.** That a manifest or directory is absent from the
  snapshot doesn't mean the working checkout can't compile it.
- **A parse failure proves nothing.** It is no evidence that those sources take no part in
  another target.

Prime's bridge counterexample is a three-package checkout. A bridge target links both M's
provider and a helper. The helper defines a macro through an unproved `include!`, and the
macro introduces an alias of M. The bridge also has a path dependency in a git-ignored
`vendor/` directory, present during the build and absent from the snapshot. The checkout
compiles. If the bridge were dropped for its absent vendor manifest, the only common target
would vanish, and the helper's input would be ruled irrelevant to M when it isn't.

The only way out of "relevant" is **a pinned, positive proof that the input and M are
separated in the actual compilation scope**. That proof is the complete graph of this
section, with no unknowns on any path to either side.

#### When the proof gives up

The proof gives up in any of these cases. The input then stays relevant, N(M) is open, and
the answer falls back:

- **Checked-in Cargo configuration.** The checkout has a `.cargo/config` or
  `.cargo/config.toml` at any depth that sets any key that can add linkage or change what is
  compiled:
  - **`rustflags`, of any kind:** `[build] rustflags`, `[target.*] rustflags`,
    `[target.*] rustdocflags`. Prime's offline fixture links two checkout crates with no
    declared dependency through `[build] rustflags = ["--extern", …]`.
  - **Other keys:** `[patch]`, `paths`, `[target.*] linker`, `[target.*.<lib>]` overrides,
    `[build] rustc`, `rustc-wrapper` or `rustc-workspace-wrapper`, `[source]` replacement,
    `[unstable]`, and `[env]`.

  Recognising every such key is more work than the gain is worth, so the rule is simpler:
  **any checked-in `.cargo/config*` at all** gives up. Its effects are not represented in the
  graph.
- **Membership.** A file of M, or the incomplete input, has unknown membership, or no target.
- **Producer coverage.** A selected producer covers any Rust document of the revision. The
  producer's linkage (its own `cargo metadata` run, environment and fetched sources) isn't
  captured. So it may connect targets this graph keeps apart, and its sites are part of the
  relation.
- **Bounds.** The graph exceeds its bound ([section 8](#8-bounds)).

**What the proof is relative to.** It is a statement about the pinned configuration: the
retained manifests and the checked-in tree. Configuration outside the checkout can't be read
at the pin: `RUSTFLAGS` and other `CARGO_*` environment variables, a user-level
`~/.cargo/config.toml`, and `.cargo/config*` in directories above the checkout. The
amendment states this as an express limit of the proof. Without it, no checkout could ever
use the proof.

#### Where it falls back, plainly

The proof helps only when the target graph is complete:

- no checked-in Cargo configuration;
- no producer covering the revision;
- every path dependency's manifest captured;
- every manifest parsed;
- every incomplete input and every file of M in a known target.

**On a checkout with build-time-fetched vendor directories, answers keep #1688's behaviour.**
That includes this repository: `drivers/pyrefly` and `drivers/rust-analyzer` depend on
`vendor/…` paths missing from the snapshot. The same goes for a checkout with a selected Rust
producer, or with any checked-in `.cargo/config*`. Falling back there is preferred to
reporting completeness from an incomplete linkage graph.

**Owner ruling (2026-12-19): sound only.** No blanket exclusion of unbuildable or unknown
packages: the earlier question 6 is answered no.

#### Computation

The graph and the document memberships depend only on the pin. The core computes them once per
pin, with the inventory: the reflexive-transitive linkage per target, and for each incomplete
input the set of targets that link one of its targets. An answer then intersects that set
with the set of targets that link one of M's targets.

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
| A macro invocation with a checkout definition | Its own text matches by the rules above, or its chain summary ([section 2.3](#23-macro-definition-chains)) holds a name in N(M), or carries a flag that would count here directly: a glob, a keyword-only path, `Self` under the `Self` rule, a tuple-field access in occurrence mode, a kept literal, or a reach to a file of M (or one that can't be resolved). It also counts when the summary is untrusted. This holds **even when every definition in the chain is outside S**: a producer can attribute a site that a body spells to the invocation. |
| Any other macro that #1738 and #1788 don't prove | Its own text matches, or #1738 or #1788 keeps its literals. |
| A built-in inert attribute (the rules.md list: `cfg`, `cfg_attr` predicates, `test`, `allow` and the other lints, `doc`, `inline`, `repr`, `must_use` and the rest; `path` is not on this list) | Never, with two exceptions: `derive(…)` paths match M's derive-macro names, and in occurrence mode a `doc` attribute or doc comment is matched by name, since an intra-doc link may resolve. |
| `#[path = "…"]` (an attribute item, in whole-text probing or in a token tree) | Its literal resolves, as #1271 resolves it, to a file of M, or can't be resolved. This is a reach test, not a name test. |
| Any other attribute (derive helpers, attribute macros) | By name anywhere in it, **its string literals included**. `#[serde(with = "crate::codec")]` names a path in a literal. This differs from #1738, which skips attribute literals and calls a derive that reads them the `procMacros` limit. File-level references have no such limit, so they keep the literal. |
| A proved `include!` | Its target is a document of M (a reach site), or its included text matches by #1738's include rule. An unproved `include!` counts always, as in #1738. |

A gap document's sample is its first matching place, as in #1674, not its first uncovered
place. Its cause code is unchanged.

### What the probe can and can't prove absent

| Reference kind | Proved absent when the text doesn't spell it? |
| --- | --- |
| Qualified paths `a::b::Target`, `use` imports and leaves | Yes, by the segment that reaches M |
| `use … as` renames, re-export aliases, `extern crate … as` (keyword sources included) | Yes, through the checkout-wide closure, while the inventory is complete for M |
| Glob imports and glob re-exports | No. Any glob counts. |
| Trait method references through generic bounds (`t.run()` with `T: Tr`) | Yes. The method's name is declared in M when the trait is in M; a concrete impl method in M is declared in M too. |
| Types inside macros (`vec![Original; 3]`, `PhantomData::<Original>`) | Yes, by name |
| Sites or items that checkout macro chains produce | Yes while the chain is trusted; otherwise always counted, or N(M) is open |
| Derive inputs | They are measured items. Helper attributes match by name, literals included. |
| Reach sites (`#[path]`, `include!`, Cargo path dependencies) | By their resolved file, never by name |
| Sites that a proc macro or an out-of-checkout macro hard-codes, with no spelling in the checkout | No. This is the `rustNames` limit ("macros … remain uncertain"); see [question 3](#12-questions-for-the-owner-and-supervisor). |
| Implicit uses (operators, `Deref`, `Drop`, method resolution with no spelling) | Not sites in either evidence source |

## 4. Measured unproven sites

#1688 counts, for an inbound answer:

- every residual or unresolved site in S, because it "could reach any destination";
- every mapped site whose targets aren't proved, including sites already mapped to M with a
  stale or residual proof.

This section narrows only the **membership of sites with no target in M**. It never changes
how a recorded site is classified (bound or unproven), and that keeps it consistent with
[section 5](#5-producer-scip-evidence-and-1684).

- **Sites mapped to M are never dropped.** A site with any target in M stays in the relation
  as #1688 counts it, whatever it spells and however stale its proof.
- **Other candidates are judged by their recorded kind, with a full witness, never by an
  isolated byte range:**

  | Site kind | Witness |
  | --- | --- |
  | `import` | The resolver's full path for the leaf (`Import.path`, group prefix included) and its alias, as the extractor recorded it. A grouped leaf `use crate::provider::{Original};` has the range of `Original` but the path `crate::provider::Original`. |
  | `reference` (a qualified path) | The segments of the full path node at its range in the pinned text |
  | Producer occurrence (`fresh` or `possiblyStale`, in the pinned text) | The occurrence's spelling, plus the full path syntax that contains it in the pinned parse |
  | #1271 reach (a Cargo path dependency with its zero-length range, `#[path]`, `include!`) | Its resolved file: it stays when that file is in M or unresolved. Never a name test. |

- **A candidate whose witness passes the probe** for its document's mode stays in M's relation.
  One whose witness doesn't pass is outside it.
- **The #1688 rule stays** for any candidate whose kind isn't one of these, whose witness isn't
  available (no full path, a parse that doesn't hold it), or whose spelling isn't the pinned
  text (`stale`, historical or pending producer sites).
- **When N(M) is open, #1688's rule applies to every site.**

This is not the alternative the owner rejected for #1688 (leaving out unresolved sites in M's
own files). That rule dropped sites by location. This one drops a site only when a name proof
rules it out, and the two-pin facade case stays unproven, because `Renamed` is in the
inventory. It still narrows the membership of unknown sites, which #1688's owner rulings set,
so it needs **owner approval** ([question 1](#12-questions-for-the-owner-and-supervisor)).

**Retaining witnesses.** `SiteProof` keeps only an ordinal and proof flags today. Sampled
`Site` records don't generally keep the full lexical path, and an ordinal can't recover an
unsampled site's witness. So:

- **When a site is recorded,** the core retains a witness for every candidate this section
  could narrow: a site with a residual, no target, or no current proof. The witness is its
  kind, its full lexical path (from the extractor's `RawSite` destination: the full import
  path and alias for an import, the path segments for a qualified path), or its reached file
  for a reach site. For a producer occurrence, it is the occurrence's spelling and the full
  path around it in the pinned parse.
- **Segments are interned,** and retained witnesses are charged to the reference work bound,
  with their own cap of 4 MiB per core.
- **A candidate whose witness wasn't retained,** because of the cap or a reconstruction that
  failed, has no witness, and keeps the #1688 rule.

`Scope::add` takes the answer's `could_reach(witness)` predicate.

## 5. Producer (SCIP) evidence and #1684

- **Settlement is unchanged.** An exact, fresh producer region proof still discharges its
  native gap before any probing. A located skip, an unlocated applicable skip, caps,
  exclusions and a stale or pending basis still block credit. Whole-document blockers still
  make the whole document uncovered, and the whole document is then probed
  ([section 7](#7-non-rust-documents-and-whole-document-causes)).
- **Credit and inventory are independent.** A proved region is no longer a gap, but its text
  still feeds the alias inventory and the macro chain summaries ([section 2](#2-the-targets-names-nm)).
- **Recorded producer sites keep their #1688 classification**, bound or unproven. Section 4
  only decides whether an unproven candidate with no target in M belongs to M's relation. The
  probe over uncovered text concerns only sites a producer could have emitted but didn't
  prove.
- **The mode is chosen per document, from the selected producer's coverage**
  ([section 1](#1-what-a-hidden-site-must-spell)). In a checkout without an imported producer,
  every document is in path mode.
- **#1684's own `referenceCoverage` on call lists and graphs** keeps its name probe
  (`Probe::Reference` with the declaration's name). Three refinements apply there by the same
  reasoning: keep string literals in non-inert attributes, apply the alias closure, and apply
  the macro chain summaries. Whether they land in the same change is
  [question 5](#12-questions-for-the-owner-and-supervisor).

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
  text was read, has its whole text probed by the same rules, as #1674 does for calls.
  - The scanner works on tokens, not syntax, so parser recovery doesn't affect it.
  - Every `#[path]`, `include!` and `mod` in that text gets the reach test of section 3,
    since its reach sites may be lost too.
- **Unread sources** (`oversized`, `notUtf8`, `nonRegular`) always count, as in #1674 and
  #1688. They also make the alias inventory incomplete ([section 2.2](#22-the-alias-inventory-and-its-closure)).

## 8. Bounds

These follow #1762's discipline. A budget that runs out falls back to #1688's behaviour and
says so in the `note`. Only the deadline fails, with the retryable `deadline_exceeded`, never
a partial answer.

- **Declarations of M:** one grouped read. N(M) is capped at 16,384 names, #1738's merged-word
  bound.
- **Pass A: the inventory and chain summaries,** once per pin, memoized in the core.
  - **What it reads:** the whole pinned text of every selected Rust document (25.7 MB on this
    repository), one document at a time, through the admitted snapshot read.
  - **Includes:** proved `include!`s are followed under #1738's bounds (4 edges, 64 lookups,
    8 MiB, 16,384 merged words).
  - **Deadline:** checked before each document and every 1,024 grouped rows.
  - **Caps:** 16,384 alias pairs and 4 MiB of retained inventory bytes, charged as they are
    kept.
  - **If the deadline cuts it,** the memo isn't kept. The answer fails retryable, and the next
    answer starts again.
- **Macro chains:** at most 1,024 definitions, 8 MiB of definition bodies, 16,384 merged
  summary words and the six flags. Each summary is merged into a caller once, as #1762's
  include summaries are. The deadline is checked at each definition and each merge. A chain
  past these bounds is untrusted.
- **Closure:** a worklist that sees each name and each pair once, with the deadline checked
  every 1,024 steps. It stops when the worklist is empty or the name cap is reached.
- **Pass B: the probe.** It reads each searched document's uncovered bytes once more, one
  document at a time, with the same include bounds.
- **Target graph (section 2.6):** once per pin. At most 4,096 targets and 65,536 edges.
  Linkage is computed by one breadth-first walk per target, with the deadline checked every
  1,024 steps. Past a bound, the proof gives up and incomplete inputs stay relevant.
- **Unproven sites:** witnesses are retained when sites are recorded
  ([section 4](#4-measured-unproven-sites)), and tested with the deadline checked every 1,024
  sites.
- **What it reads:**
  - once per pin, the revision's Rust text;
  - per answer, the searched documents' uncovered bytes. On this repository that is about
    1.3 MB of opaque-region text, the same bytes #1674's calls probes already read. #1688
    read none.

  One N(M) serves the whole answer, and Explore's `in` and `users` share it when M is the
  same.

## 9. Expected effect

This is **a script estimate for this repository, not a measurement**. It must be remeasured
after #1788 lands and the conservative fallbacks here are settled. A token-level script
approximates the opaque regions, the declarations and the rules, and leans conservative: it
counts fields and parameters as declarations, and uses a crude visibility test without the
effective-visibility rules. The fallbacks are estimated separately, below the table. The
sample was 120 random single-file targets under `src/`, with the whole checkout (823 Rust
documents) as S. Today every target gets all 775 documents that have opaque regions in this
approximation.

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
  documents after #1788, before fallbacks.
- **In occurrence mode, common field and method names dominate**: `path`, `name`, `kind`,
  `id`, `language`, `key`. Without V, about 60% of the documents remain. With V, a typical
  target keeps about 19.
- **Directory targets** have larger name sets and keep more.
- **The benchmark corpus** has a similar shape (693 partial of 740 Rust documents). It should
  see similar proportions, with the mode set by whether its producer covers each document.
- **`unprovenSites`** was not estimated; the build measures it, together with how often
  N(M) falls back. Without [section 4](#4-measured-unproven-sites), no inbound answer here can
  be `complete`, whatever the gaps.

### How often answers here would still fall back

This is a survey of this repository's tree, not a run.

**What is in the tree.** The 823 Rust files sit under 21 Cargo packages:

- the root `trellis` package: its lib, its bins, three examples, the integration tests under
  `tests/`, and `build.rs`;
- `drivers/pyrefly` and `drivers/rust-analyzer`;
- two `tools/` packages;
- 16 packages under `tests/fixtures/`, several of them nested workspaces.

The root package has no path dependencies, and no other package declares one on it.

**The incomplete inputs found:**

- the `OUT_DIR` include in `tests/fixtures/resident-ra/build-inputs/gen/src/lib.rs`;
- the proc-macro crates `…/build-inputs/pm` and `…/expansions/macros`.

All three are fixture packages in their own nested workspaces. The survey found no unread Rust
document: the largest Rust file is about 1 MB, under the default 2 MiB `--max-file-bytes`. Nor
did it find metavariable macro forwarding, `paste!` or `concat_idents!` outside comments and
test strings in the root package. The root package's two real includes, `build/*.rs`, are
captured documents and are proved.

**Result under the sound rule.** The two driver packages each depend on a `vendor/…` path
missing from the snapshot. Each is an unknown package that links everything, so each connects
the fixture inputs to the root package's targets. **Every answer on this repository falls back
to #1688.** Two more conditions would block the proof on their own:

- a selected rust-analyzer producer covers this revision;
- any checked-in `.cargo/config*` (this repository has none).

The fixture inputs would be irrelevant to the root package's targets only on a checkout with
the drivers' vendored sources captured, no producer selected and no checked-in Cargo
configuration. There, root-package targets would keep their target-scoped answers. They would
fall back only for M's own reasons ([section 2.4](#24-when-nm-is-open): about 1 in 120 in the
sample) and on budgets.

**What the build measures.** The build measures the fallback rate on this repository and on
the benchmark corpus first. Where an answer falls back, it is #1688's answer, unchanged.
#1789 helps only checkouts whose whole revision has no incomplete alias input, or whose
target graph is complete.

## 10. Tests

Published-fixture tests at the MCP boundary (Explore `in` and `users`) assert `status`,
`gapDocuments`, `unprovenSites`, and the sampled `path:line`. Each test runs in path mode, and
again in occurrence mode where a producer fixture applies. Unless a case says otherwise, the
facade or macro definition it uses is **outside S**. Every fallback case also asserts that
`gapDocuments`, `unprovenSites` and `status` equal #1688's at the same pin.

**Positive cases:**

1. **Name in no region.** M's names appear in no uncovered region, and no glob, keyword path,
   `Self` or kept literal applies: `gapDocuments:0`. With no residual site spelling M's names,
   the answer is `complete`.
2. **Name in one region.** M's name appears in one region of one document: `gapDocuments:1`,
   sampled at that place.
3. **Unrelated unresolved site.** An unresolved site elsewhere whose witness names nothing in
   N(M) is no longer in `unprovenSites`. A control, a residual site whose witness spells M's
   name, stays unproven.
4. **Inert attributes.** A document whose only regions are inert attributes
   (`#[derive(Debug)]`, `#[cfg(test)]`) is not a gap for any target.
5. **Option V, if accepted.** A private field name of M used in a region outside M's subtree
   is not a gap. A control inside the subtree is.
6. **An unrelated workspace member, on a complete graph.** The checkout has every manifest
   captured and parsed, no checked-in `.cargo/config*`, and no selected producer. A workspace
   member with its own unread document, or an `OUT_DIR` include, that no target links
   together with M's crate is proved irrelevant
   ([section 2.6](#26-irrelevance-by-cargo-target-linkage)). M's answer stays target-scoped,
   not #1688's.
7. **An irrelevant fixture, on a complete graph.** A nested fixture workspace with a
   proc-macro crate, and no path to or from M's package, doesn't block M. Controls: the same
   checkout plus a checked-in `.cargo/config.toml`, or a missing vendored path dependency, or
   a selected producer. Each falls back.

**Negative cases (stay `partial`, or fall back):**

- **The alias inventory:**
  - #1688's facade pin: `use crate::facade::Renamed` in an opaque region, with the measured
    `pub use crate::provider::Original as Renamed`.
  - The same alias hidden in a `cfg_if!` in the facade.
  - The same alias in a region of the facade that a producer proved (#1684 credit).
  - The same alias in a fragment `names.inc` that the facade includes, where the fragment is
    not a selected native document: it has no proved pinned bytes, so the answer falls back.
  - The same alias in an included `.rs` fragment that is a selected native document: it is
    read, and `Renamed` counts.
  - An unread (oversized) facade: N(M) is open, and the answer falls back.
  - A facade with `include!(concat!(env!("OUT_DIR"), …))`: falls back.
  - Prime's package with separate `consumer` (bin) and library targets and no declared
    dependency: `pub use <lib>::Original as Renamed;` in the binary's facade, with the
    consumer naming `crate::facade::Renamed`. The bin links the lib through implicit
    same-package linkage, so the facade is relevant to M. Two variants: the facade read
    (`Renamed` counts), and the facade unread (relevant, so the answer falls back).
  - `extern crate self as public_api;` as a measured item in the crate root, with M = the
    crate root, and `public_api` used in an opaque region. The inventory reads it from pinned
    text, not from the import table.
  - A measured `type A = provider::Original;`, with `A` used under `Self` in an opaque
    region.
  - `use crate::provider::{self as p};`.
  - A five-hop alias chain in occurrence mode (beyond `references:v2`'s four edges).
  - `extern crate x as y`.
  - A crate renamed by a dependency key.
  - A metavariable alias (`Original as $n`), which falls back.
- **Target linkage (section 2.6):**
  - A macro defined in a crate that doesn't link M, invoked in a third crate that links both
    and expanding to `::m_crate::Original`: relevant, so an unread definition document falls
    back.
  - An input linked to M only through a dev, build, optional, feature-gated or
    target-specific dependency, a renamed dependency, `workspace = true` inheritance, or a
    `[patch]` path: relevant.
  - Prime's `--extern` fixture: two checkout packages with no declared dependency, linked by
    `[build] rustflags = ["--extern", …]` in a checked-in `.cargo/config.toml`. Any checked-in
    `.cargo/config*` falls back.
  - Prime's bridge fixture: a bridge target links M's provider and a helper whose unproved
    `include!` defines an alias-introducing macro, and the bridge has a path dependency in a
    git-ignored `vendor/` absent from the snapshot. The bridge stays an unknown package, the
    input stays relevant, and the answer falls back.
  - A path dependency to a directory missing from the snapshot, and a manifest that doesn't
    parse: an unknown package that links everything, so relevant.
  - A selected producer covering any Rust document of the revision: falls back.
  - An incomplete input, or a file of M, reached by no target or by a construct the reader
    can't follow: falls back.
  - A graph past its bound: falls back.
- **Macro chains:**
  - `relay!{}` invoked in S, whose body invokes `leaf!{}`, whose body spells
    `$crate::provider::Original`. Both definitions are outside S. The gap is at the
    invocation.
  - The same chain placing the only externally nameable item in M, referenced by that name in
    S.
  - `relay!{}` → `leaf!{}` → `use super::*;` in a child module, with M = the parent file:
    the summary's glob flag makes the invocation count, though no name of M is spelled.
  - A chain ending in `include!("x.rs")` with x.rs in M, and one ending in
    `#[path = "x.rs"] mod y;`: the reach flag counts.
  - A chain ending in a keyword-only path.
  - A cyclic chain.
  - A chain that forwards through `$m!`, which is untrusted.
  - A chain that invokes a checkout proc macro, which is untrusted.
  - A chain past the definition bound, which is untrusted.
- **Globs:** a hidden `use crate::facade::*;` over a glob re-export of M, and a hidden
  `use super::*;`.
- **Modules:** a `#[path]` module named differently from its file, with the `mod` item hidden
  in a `cfg_if!`.
- **Macro-generated items in M:** a `paste!` item, and an unknown derive generating
  `FooBuilder`.
- **Macro forwarding:** `relay! { Original }` into `$crate::provider::$f`.
- **Measured witnesses:**
  - An unresolved grouped leaf `use crate::provider::{Original};` stays unproven for M.
  - A Cargo path-dependency reach site to M's library root stays, judged by its target.
  - A `#[path]` reach in a document under the whole-document fallback stays.
  - A site mapped to M with a stale proof stays unproven, whatever it spells.
  - A site with no witness stays unproven.
  - An unsampled unresolved site past the witness cap stays unproven: there is no witness,
    so the #1688 rule applies.
- **Name-free shapes:** a keyword-only path (`pub(in super::super)` in a token tree); `Self`
  in an impl of M's type; a tuple field `.0` of M's tuple struct.
- **Attribute literals:** `#[serde(with = "crate::codec")]` with M = `codec.rs`.
- **Option V, if accepted:** a public trait's method (no `pub` token) used outside M's subtree
  stays a gap, and so do a public enum's variant fields.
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
- **Bounds:**
  - Alias, retained-byte and chain budgets that run out give #1688's answer, with the
    `note`'s reason, and no failure.
  - A long flat alias chain charges one step per pair.
  - A held deadline gives `deadline_exceeded`.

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
> any other cause. A site could reach M when the text holds:
>
> - a name of M;
> - a glob, or a path of keywords only;
> - `Self` in an impl or trait of M;
> - an invocation of a macro whose definition chain spells a name of M, can produce any of
>   the other shapes in this list, or can't be followed;
> - a reach to a file of M;
> - where a producer covers the document, a tuple-field access of M's tuple type.
>
> Literals, comments and macros are read under #1738's rules, as amended by #1788.
>
> **The names of M** are:
>
> - its declarations that another file can name;
> - its module, crate and macro names;
> - the identifiers in its own uncovered text, and those its macro chains place in it;
> - every alias of any of them, keyword-sourced aliases included, with no edge limit.
>
> Aliases are read from the pinned text of every selected Rust document, whatever M, the
> searched documents or producer credit are. The answer counts every uncovered region and
> every residual site, as before, and the note says why, when:
>
> - the names can't be bounded; or
> - an input that could hold an alias has no proved pinned bytes, and the Cargo target graph
>   at the pin doesn't prove it irrelevant to M.
>
> An input is irrelevant to M only on a pinned, positive proof of separation: no target links
> both a target containing it and a target containing a file of M. The graph's links include
> implicit same-package linkage, every declared dependency kind, workspace inheritance and
> patches.
>
> An unknown package links everything: an unparsable manifest, a missing path dependency, an
> unproved inheritance root, or an incomplete input of its own. The proof is not used when the
> checkout has any checked-in `.cargo/config*`, when a selected producer covers any Rust
> document, or when an input or a file of M has unknown membership.
>
> The proof is relative to the pinned configuration. Environment variables, user-level Cargo
> configuration and configuration above the checkout are an express limit.
>
> **Path and occurrence modes.** Where no selected producer covers a document, a name counts
> only where a native site could hold it: next to `::`, in a `use` or `extern crate`, or inside
> a user macro, a non-inert attribute or a macro definition. Elsewhere it counts anywhere.
>
> **Unproven sites name the target.** A site with a target in M stays as before. Any other
> residual, unresolved or unproved site in S stays unproven only when its recorded witness
> passes the same test: the full import path for an import, the full path for a qualified
> path, the occurrence and its enclosing path for a producer site, and the reached file for a
> reach site. A site without a witness, and a stale, historical or pending site, keeps the
> #1688 rule.
>
> **Unchanged:** outbound answers, non-Rust documents, unread sources, cause codes, the summary
> shape and `toolVersion`.

**Ratification.** The probe parts (sections 1, 2.1–2.4, 2.6, 3 and 5) stay in the sound-probe
direction that #1674, #1684 and #1738 set. They can be ratified by the supervisor under the
owner's amendment-ratification delegation (2026-11-08). Three parts go to the owner, because
they change what was ruled or what `complete` rests on: section 4, which narrows #1688's
membership of unknown sites; option V; and question 3. Section 2.6 follows the owner's
ruling of 2026-12-19, "sound only": the earlier question 6 is answered no. Its express limit
on configuration outside the checkout is for the supervisor to confirm under that ruling.

## 12. Questions for the owner and supervisor

1. **Section 4: narrow the membership of unknown sites by the same name proof?** Sites mapped
   to M are kept, and witnesses come from recorded kinds and full paths. Recommended: yes.
   Without it, no inbound Rust answer can be `complete`.
2. **Option V: effective-visibility narrowing, on the "checkout compiles" assumption of #1210
   and #1223?** It applies the effective-visibility rules of section 2.5 (trait and enum items
   inherit), with the broad test wherever that proof isn't available. Recommended: yes, as a
   second slice after the base probe is measured. In the estimate it moves occurrence mode
   from about 60% of documents to a median of about 19.
3. **The macro limit.** Sites that a proc macro, or a macro from outside the checkout,
   hard-codes into the calling crate with no spelling anywhere in the checkout: are they
   covered by `rustNames` ("macros … remain uncertain")? Or does references need a `procMacros`
   limit code (a closed-set addition, so a catalog change and a `toolVersion` bump)?
   Recommended: covered by `rustNames`, and the amendment says so. Checkout macro chains and
   facades are not part of this question: section 2 follows them, or falls back.
4. **Order.** Recommended: #1788 first. This change consumes #1788's literal classification,
   and the 38-document floor stays until #1788 lands.
5. **#1684's call-list `referenceCoverage`:** apply the attribute-literal, alias-closure and
   macro-chain refinements in the same change? Recommended: yes. They only add gaps.

**Ruled:** the earlier question 6 (leaving packages that can't be built out of the target
graph) was answered no by the owner on 2026-12-19: sound only, with no blanket exclusion of
unbuildable or unknown packages ([section 2.6](#26-irrelevance-by-cargo-target-linkage)).
