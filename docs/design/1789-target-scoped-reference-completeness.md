# Design note: target-scoped reference completeness (#1789)

> **For calls, read [the calls-first settlement note](1789-calls-first-settlement.md)** (owner
> decision, 2026-12-21). It replaces R1, R2's deferral and the build order below for "who calls
> X" answers. This note remains the design for references.

**Status:** Proposed, for design review before any code (owner rule, 2026-12-19: soundness
work gets a reviewed design note first). No product code and no contract text are in this
change. The draft amendment is in [section 11](#11-contract); it is written into
`docs/amendments/` with the build, after this note is reviewed.

**Revision history.**

- **This revision** answers trellisbot's review at `172c9331`. The substitution guard adds
  `mod` and `path` attributes (trellisbot's `mount!` control).
- **Before that,** it answered Prime's HOLD at `5264cc66`. An unproved macro invocation
  anywhere whose tokens, or any checkout transcriber, hold `use`, `as` or `extern` makes the
  alias inventory incomplete (Prime's `assemble!` control).
- **Before that,** it answered Prime's HOLD on the fallback at `446cd591`:
  - §11 and the active sections no longer derive M's names from macro chains.
  - The live definition-body inventory scan is separated from the deferred name and flag
    projection, and never follows a nested invocation by name.
  - An unproved `thread_local!` no longer gets an exemption; only #1788 B3's proved identity
    does.
  - It also takes trellisbot's deferral of name-based narrowing of macro invocations, at
    `56f85f96`.
- **Earlier,** it answered Prime's HOLD on §0 at `ef1a1da7`:
  - Rust phase-1 reference credit is no longer a basis (#1793).
  - R1 becomes complete in-region use accounting, shipped as a versioned driver and reader.
  - R2 is deferred.
  - The sequencing is decided (below).
  - The estimate now covers R1 alone, and R1 with R2.
- **The previous revision** followed two decisions of 2026-12-19:
  - **The owner's ruling that Rust completeness is producer-first.** Where rust-analyzer
    evidence positively proves a gap, it settles the gap. The syntactic probe of sections 1–4
    is the fallback ([section 0](#0-producer-first)).
  - **The coordinator's decision to defer the Cargo-linkage irrelevance proof**, after Prime's
    HOLD at `4e2d247b`. Incomplete alias inputs keep the plain #1688 fallback, and Prime's two
    counterexamples are recorded as the bar for any future linkage proof
    ([section 2.6](#26-deferred-a-cargo-linkage-irrelevance-proof)).
- **It keeps the answers to Prime's earlier HOLDs**, at `64b8e626` and `29c7e52c`:
  - **Alias inventory.** It is built from the whole checkout, independently of M, S and
    #1684's gap credit. It reads every alias-capable input from pinned snapshot bytes. An input
    it can't read that way opens the name set, and keyword sources such as
    `extern crate self as public_api` are resolved
    ([section 2.2](#22-the-alias-inventory-and-its-closure)).
  - **Macro chains.** Definitions are followed through chains wherever they are defined, with a
    bound. A chain's summary carries the globs, keyword-only paths and reach sites it can
    produce, not only its identifiers. Anything past the bound is untrusted
    ([section 2.3](#23-macro-definition-chains)).
  - **Measured sites.** They are judged by their recorded kind and full path, which the core
    retains for each unproven candidate. Sites already mapped to M stay as #1688 counts them,
    and a missing witness falls back ([section 4](#4-measured-unproven-sites)).

**Build order** (decided 2026-12-19):

1. **#1731.** Keep the `ra-driver-fbfc9b88f77b` tag, and qualify #1731 for its ratified
   slice-2 scope. It grants no new reference credit.
2. **#1793** withdraws the legacy Rust reference-gap credit and keeps the rows.
3. **#1690's slices 3–5** proceed for their transport and rows. Slice 5's C3 generated uses
   become rows that settled gaps route to.
   - **Rust C5 gap credit stays off.** #1690's C5 clause 8 requires phase-1 reference credit
     for the same region, and #1793 withdraws that for Rust. So Rust C5 credit can't pass as
     written, and stays off until a ratified, R1-based replacement for clause 8.
   - **#1731's qualification and slices 3–5** can proceed regardless.
4. **R1** ([section 0](#0-producer-first)) lands later as a versioned driver and reader, with
   its own release and qualification.
5. **#1788 and this note's fallback probe** follow. They don't depend on R1.

R2 is deferred.

**The fallback probe depends on #1788.** Its design note,
`docs/design/1788-inert-macro-literals.md` on branch `design/1788-inert-macros`, has no pull
request yet. It decides which literals in local and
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

0. **Producer first.** A whole-trigger gap is settled by the producer when fresh rust-analyzer
   evidence carries R1's complete in-region use accounting and routes every use to an admitted
   row or a proved exclusion. Phase-1 credit doesn't count for Rust (#1793). A settled gap
   counts toward M only through the producer rows that reach M
   ([section 0](#0-producer-first)). Everything below is the fallback for gaps the producer
   doesn't prove.
1. **Inbound gaps are target-scoped.** An unsettled region of a searched document counts only
   when the [reference probe](#3-the-probe-over-uncovered-text) finds something in it that
   could reach M: a name in the target's name set N(M), or one of a few name-free shapes.
2. **N(M) is closed under every renaming the resolver and the producer follow.**
   - **What it covers:** declared names, module and crate names, macro names, names declared
     inside M's own opaque text, and every alias chain, with no edge limit.
   - **What opens it instead:** an item-position invocation in M of any macro not proved by
     #1738's or #1788 B3's identity rules.
   - **Where the aliases come from:** an inventory of the whole checkout, independent of M, of
     S and of producer gap credit.
   - **When it gives up:** if N(M) can't be bounded, or an alias-capable input has no proved
     pinned bytes, the unsettled gaps and residual sites fall back to #1688's behaviour
     ([section 2.4](#24-when-nm-is-open)). There is no Cargo-linkage exception
     ([section 2.6](#26-deferred-a-cargo-linkage-irrelevance-proof)).
3. **Two probe modes per document.** **Path mode** applies where no producer covers the
   document, so its only possible sites are native `references:v2` sites, which are always
   paths. **Occurrence mode** applies to a producer-covered document's unsettled gaps, where
   any identifier could be a site ([section 1](#1-what-a-hidden-site-must-spell)).
4. **Inbound unproven candidates are target-scoped, by each site's recorded kind and full
   path,** for sites no fresh producer binding proves.
   - Sites already mapped to M are never dropped.
   - Reach sites are judged by the file they reach.
   - A site whose kind or path isn't available stays unproven.
   - This narrows #1688's membership of unknown sites, so it needs owner approval
     ([section 4](#4-measured-unproven-sites)).
5. **Outbound relations, other languages and unread sources are unchanged**
   ([sections 6](#6-outbound-relations-unchanged) and [7](#7-non-rust-documents-and-whole-document-causes)).
6. **Option V (visibility) is deferred** until producer-first is measured
   ([section 2.5](#25-option-v-visibility-deferred)).
7. **No output shape changes, and `toolVersion` is unchanged.** Only which documents and sites
   are counted changes, and the `note` text when the probe falls back.

## 0. Producer first

**Owner ruling, 2026-12-19:** Rust completeness is producer-first. Where rust-analyzer covers a
document at the pin with a positive proof, its evidence settles the macro, alias and linkage
questions. It resolved them against Cargo's real graph: `RUSTFLAGS`, configuration and vendor
directories included. The syntactic probe of sections 1–4 is the fallback where no producer is
configured, where coverage is stale or missing, or where the producer's proof is absent
(inactive `cfg` or features, proc macros without a server, failed build scripts).

### No Rust reference credit without in-region use accounting

#1684's phase-1 reference credit (#1721) is **not** a basis for settling a Rust reference gap.
Prime showed that it can credit a region that still holds an unemitted reference:

- an unresolved `keep!(Present)` emits no occurrence and no diagnostic;
- a compiler-checked `format_args!("{Present}")` with an imported `const` has no occurrence
  inside the literal.

Both have complete, all-zero #1690 trigger accounting. Credit is built from admitted claims,
skips and omitted native claims, with no inventory of the names in the region.

[#1793](https://github.com/SquashMerge/trellis/issues/1793) withdraws Rust reference-gap
credit and keeps the admitted rows. It is fixed separately. This note assumes #1793: a Rust
reference gap is settled by the producer only through R1 below. Neither phase-1 credit nor
#1690's C5 counts alone settle one.

### When the producer settles a gap

A recorded `reference` gap G of a searched Rust document D is **settled by the producer** when
all of these hold at the answer's pin:

1. **Fresh coverage.** D has a selected, requested rust-analyzer coverage tuple that is fresh
   at the pin: not stale, pending or a historical projection (#620).
2. **A whole-trigger gap.** G's range equals exactly one trigger T in #1690's A1 trigger
   inventory, which slice 3's reader stores. A gap that lies inside a trigger without equaling
   it waits for R2, which is deferred.
3. **R1 accounting proves G.** The versioned R1 record for T is present, supported and
   uncapped, and accounts for every use in G (below). Absent, unsupported, older or capped
   accounting gives no credit.
4. **Every use is routed.** Every use R1 accounts for has one of these: an admitted producer
   row (a SCIP occurrence row, or a C3 generated-use row once #1690's slice 5 lands), an
   equivalent deduplication, or a proved exclusion from the relation. No use carries a blocker.
5. **Nothing blocks G.** No located skip intersects G, and no unlocated blocker applies to D.
   Until #1690's slice 6, a would-be generated-member target is a blocker, as C5 says.

### What a settled gap means for M

A settled gap is not a gap document for any target. Its references are the producer's rows,
which are sites of the relation, bound or unproven under #1688. So D counts toward M through G
only when one of those rows has a target in M, and then as a site, not as a gap. No name,
alias inventory or linkage reasoning is applied to a settled gap. The producer's resolution
already reflects the real effective linkage.

### R1: complete in-region use accounting

A count of failed classifications isn't enough: zero unresolved names doesn't prove that every
use was emitted. R1 is a **positive inventory**, from the driver, of every use in the trigger's
region. It is independent of the SCIP occurrence list.

**What it enumerates**, for trigger T and every trigger nested in or delegated from T's
expansion:

- **Every eligible source use in T's range.** That is every name or path segment that could
  resolve to a definition, including:
  - format-string internals: implicit captures (`{NAME}`), width and precision references
    (`{:W$}`), and named-argument labels, each kept distinct;
  - `matches!` pattern paths;
  - names the ordinary identifier walk doesn't reach.
- **Every observed expansion use:** each `source`, `definitionBody` and `generated` use in the
  walked expansions. Unresolved or unrepresented uses are carried through nested and delegated
  triggers, so a `complete` expansion status alone never stands in for them.

**How each use is recorded:** with its source range where it has one, and exactly one
disposition:

| Disposition | Meaning |
| --- | --- |
| **represented** | It names the occurrence or generated-use claim that represents it |
| **excluded** | Proved outside the relation, such as a local binding or a hygienic macro-internal local, with the proof kind |
| **blocked** | With a reason: unresolved; resolved but not representable (a definition that can't be encoded, an incomplete projection); a format label whose capture-or-label role can't be proved; a mapping that can't be proved |

**The per-trigger counts:** `eligibleUses`, `represented`, `excluded` and `blocked`. Credit
needs `eligibleUses = represented + excluded` and `blocked = 0` over T and its nested and
delegated triggers. At import, Trellis checks the routing itself: each represented use must
correspond to an admitted row or a deduplication, at its own range. Only then does it publish
the gap's credit seal, which answers read ([section 8](#8-bounds)).

**How it ships:** as a new driver protocol version and reader, its own release and its own
qualification. That qualification includes a release whose only change is the new reference
proof, with the SCIP bytes the same. A document produced by an older driver, or without the
record, keeps the fallback. It is not part of #1731's tag. That tag qualifies for its ratified
slice-2 scope, and grants no reference credit.

### R2: sub-trigger gaps (deferred)

Decision 0019's format-string, named-argument and `matches!` pattern gaps lie inside a
measured macro's invocation, so no trigger's range equals them. R2 would credit such a gap G
inside an innermost trigger T. It is **deferred**, because containment plus counts doesn't
prove it:

- **The geometry is the opposite of C3's.** C3 admits a generated row when its trigger lies
  *inside* one reference gap. Here the trigger *contains* the gap. A generated use anchored
  only at T can't be assigned to one of several subgaps by containment.
- **What R2 would need,** if later specified:
  - R1's per-use source ranges, to place every source use of T in or out of G;
  - each generated use of T placed in G, or accounted for at a separately admitted enclosing
    scope;
  - any unplaceable generated use blocking every subgap of T.
- **First fixtures:** the resolved and unresolved `matches!` pair, the resolved and missing
  implicit-capture pair, and a named-argument label as a distinct control.

Until R2 is specified and covered by emitted evidence, sub-trigger gaps take the fallback.

### What stays on the fallback

The syntactic probe (sections 1–4) handles every gap the producer doesn't settle:

- documents with no fresh rust-analyzer coverage;
- documents whose driver has no R1 record;
- gaps whose trigger isn't fully observed (`unobservable` built-in derives, `expandError`,
  `depthLimit`, `capped`, or inactive `cfg`);
- gaps with any blocked use;
- sub-trigger gaps (R2 is deferred);
- gaps no trigger accounts for: `macro_rules!` bodies, derive-helper and other non-macro
  attributes, and inert built-in attributes.

In a producer-covered document these gaps use occurrence mode. Producer coverage also disables
any linkage reasoning for the fallback ([section 2.6](#26-deferred-a-cargo-linkage-irrelevance-proof)).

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

[Section 0](#0-producer-first)'s producer settlement runs first. After #1793, Rust gaps have
no phase-1 credit, so only R1 settles them. A settled gap is never probed. Settlement
discharges gaps only. It supplies no alias or macro inventory, so section 2 still reads the
text of settled regions.

## 2. The target's names N(M)

N(M) is computed once per answer, from the admitted snapshot at the answer's pin. For a
directory or app target, it is the union over M's files.

### 2.1 What goes in

| Source | Names added |
| --- | --- |
| **Declarations** | Every native declaration owned by a document of M that another file can name: modules, types, traits, functions, methods, constants and statics, fields and variants, type aliases. Parameters, type parameters, local variables and anonymous functions are left out, since another file can't name them. |
| **Module names** | The `mod` item names that bind each file module of M, taken from the resolver's module tree. That includes `#[path]` modules, whose name need not be the file stem. The file stem is always added. |
| **Unbound modules** | When a file module of M has no proved `mod` binding, its `mod` item may be hidden in an opaque region (`cfg_if! { … mod imp; }`) or in a macro body. Then every identifier after a `mod` token in any uncovered region or macro body of the checkout is added. A `mod` item, or a `path` attribute, assembled by substitution isn't seen this way. So an unproved invocation whose tokens, or any checkout transcriber, hold `mod` or a `path` attribute makes the inventory incomplete and opens N(M) ([section 2.2](#22-the-alias-inventory-and-its-closure)). |
| **Crate names** | For a crate root in M: the package name with `-` as `_`, the `[lib] name`, and every dependency key that renames the package in a member manifest. `extern crate self as …` and other keyword-sourced aliases come from the closure ([section 2.2](#22-the-alias-inventory-and-its-closure)). |
| **Macros** | Every `macro_rules!` and `macro` name defined in M's text, and every `#[proc_macro_derive(Name)]`, `#[proc_macro]` and `#[proc_macro_attribute]` name in M. |
| **M's opaque text** | Every identifier in M's own uncovered regions, including regions a producer proved. Items that a proved `thread_local!` declares are spelled only there. Any other item-position macro opens N(M) (row below). |
| **Items placed in M by macros** | Not narrowed. An item-position invocation in M (module, impl or trait level) opens N(M), unless #1738's identity rules or #1788 B3 prove the macro: for example `std`'s `thread_local!` under B3's identity checks, with its nested checks kept. A `thread_local!` that is shadowed or otherwise unproved opens N(M) like any other macro. Narrowing macro invocations by name is deferred ([section 2.3](#23-macro-definition-chains)). |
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
- **a proc macro defined in the checkout**, since its output is code, not text. This holds
  whether or not an invocation of it is found, because invocations can't be bound to it by
  name.
- **a readable checkout macro definition that can emit text the scan can't see**
  ([section 2.3](#23-macro-definition-chains)), even though its bytes were read:
  - a nested invocation through a metavariable (`$m!`);
  - `paste!`, `concat_idents!` or `${concat(…)}`;
  - an `include!` whose path isn't a plain literal;
  - a definition past the bounds.
- **a macro that could assemble an alias or a module binding by substitution:** an
  invocation, anywhere in the revision, of a macro that #1738's identity rules and #1788 don't
  prove, when either of these holds:
  - its tokens contain a non-raw `use`, `as`, `extern` or `mod`, or carry a `path` attribute;
  - any checkout macro definition's transcriber does, since the invocation's binding to a
    definition isn't proved.

  Stable `macro_rules!` can't synthesize a keyword (#1788's C3 reasoning), so a substituted
  binding must write its keyword in one of those two places. #1788 already treats `path` as
  untrusted.

  Two compiled controls show why:
  - **Prime's `assemble!`** builds `pub use crate::provider::Original as Renamed;` from
    separately captured tokens (`assemble!(pub, use, provider, Original, as, Renamed)`), so no
    alias run appears in the transcriber or the arguments.
  - **trellisbot's `mount!`**, defined as
    `macro_rules! mount { ($name:ident, $kw:tt) => { #[path = "provider.rs"] $kw $name; }; }`
    and invoked as `mount!(renamed, mod);` in a crate root, binds `provider.rs` as module
    `renamed`. No `mod` precedes `renamed` in any text the unbound-module rule reads.
- An external macro that emits an alias spelled nowhere in the checkout is
  [question 3](#12-questions-for-the-owner-and-supervisor).
- a hidden alias whose right side is a metavariable (`Original as $n`).

**An incomplete input opens N(M), with no exception.** A Cargo-linkage irrelevance proof is
deferred ([section 2.6](#26-deferred-a-cargo-linkage-irrelevance-proof)). With N(M) open, only
the fallback falls back: producer-settled gaps stay settled ([section 2.4](#24-when-nm-is-open)).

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

**Cost of conservatism.** One unread document, unproved `include!` or untrusted macro anywhere
in the revision opens N(M) for every target. This repository has such inputs, all in fixture
packages:
- the `OUT_DIR` include in `tests/fixtures/resident-ra/build-inputs/gen`;
- the proc-macro crates `tests/fixtures/resident-ra/build-inputs/pm` and
  `tests/fixtures/resident-ra/expansions/macros`.

The `use`/`as`/`extern`/`mod` rule above also fires on any checkout where a transcriber casts with
`as` and some unproved macro is invoked anywhere. That is likely common, and the build
measures it.

So here the fallback probe never narrows by name. Only producer settlement and the
name-independent rules of section 2.4 reduce the gaps ([section 9](#9-expected-effect)).

### 2.3 Macro definition chains

**Deferred: narrowing macro invocations by name.** A summary keyed by a macro's name can't
follow how an invocation binds. trellisbot's counterexample:

- `leaf!` spells `$crate::provider::Original`;
- a module re-exports it as `exported`;
- the only searched file imports it as `relay` and invokes `relay!()`, which spells no name
  of M;
- an unrelated `macro_rules! relay` elsewhere doesn't cover `leaf`.

So in the fallback, **every invocation of a macro that #1738 and #1788 don't prove counts as
uncertain, for every target**. In item position in M, such an invocation opens N(M). The
chain summaries below are not used to narrow invocations. That could change only once an
invocation's binding is proved to resolve to the summarized definitions, through re-exports
and renamed imports, and this note specifies no such proof.

**The live part: the inventory scan of definitions.** The alias inventory
([section 2.2](#22-the-alias-inventory-and-its-closure)) reads the text of **every** checkout
macro definition body directly, for aliases and `mod` names. It never follows a nested
invocation to a definition by name. So its completeness doesn't rest on any edge whose binding
is unproved, even when a same-named definition exists. What it can't see from text makes it
incomplete:

- a checkout proc macro;
- `$m!` forwarding;
- identifier building;
- a non-literal `include!`;
- a definition past the bounds.

That is per definition and independent of how any invocation binds. One rule is per
invocation, and fails closed: an unproved macro invocation anywhere whose tokens, or any
checkout transcriber, hold a non-raw `use`, `as`, `extern` or `mod`, or carry a `path`
attribute, also makes the inventory incomplete. Substitution can assemble an alias or a
module binding that no token run spells
([section 2.2](#22-the-alias-inventory-and-its-closure)). **No name or flag
summary is computed.**

**If narrowing is revisited,** its fixtures must include the renamed, re-exported macro above,
with every definition outside the searched set, and with no unrelated incomplete input that
would mask the result by opening N(M) anyway.

**The deferred part: the name and flag projection.** What follows is the chain summary as it
would be used for narrowing, kept for reference only. Nothing in sections 2–4 or 11 uses it.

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
incomplete. Then the fallback reverts to #1688's rules:

- **Unsettled gaps count,** with one exception. A gap still doesn't count when a
  name-independent rule rules it out: an inert built-in attribute other than `doc` (a
  `derive(…)` counts only when M declares a proc macro), or a region holding nothing but
  comments and skipped literals.
- **Every residual site is unproven** (section 4 is off).
- **Producer-settled gaps stay settled** ([section 0](#0-producer-first)).

Apart from those settled gaps and name-independent rules, `gapDocuments`, `unprovenSites` and
`status` equal #1688's at the same pin, and the `note` says why. N(M) is open when:

- M uses `paste!`, `concat_idents!` or `${concat(…)}`.
- M has a `#[derive]` that isn't on a closed list of derives that add no nameable item: the
  std derives (`Debug`, `Clone`, `Copy`, `PartialEq`, `Eq`, `PartialOrd`, `Ord`, `Hash`,
  `Default`), serde `Serialize` and `Deserialize`, clap `Parser`, `Args`, `Subcommand` and
  `ValueEnum`, and thiserror `Error`. A derive such as `Builder` declares `FooBuilder` in M,
  which nothing spells.
- M has an attribute macro outside the built-in inert list (`#[cfg]`, `#[test]`, `#[allow]`
  and the rest of the rules.md list), and outside the proved `#[tokio::main]`,
  `#[tokio::test]` and `#[async_trait]`.
- M invokes, in item position, any macro that #1738's identity rules or #1788 B3 don't prove
  ([section 2.3](#23-macro-definition-chains)). A proved `std` `thread_local!`, with B3's
  nested checks, is the only exception. A shadowed or otherwise unproved `thread_local!` opens
  N(M).
- M has an `include!` that #1738's rules don't prove.
- The inventory has any incomplete input ([section 2.2](#22-the-alias-inventory-and-its-closure)).
- A budget in [section 8](#8-bounds) is spent.

**To check at build time:** whether rust-analyzer resolves a call of a derived trait method
(`x.clone()` on a type that derives `Clone`) to the trait's declaration or to the deriving
file. If it resolves to the deriving file, each closed-list derive also adds its trait's method
names (`clone`, `fmt`, `eq`, `hash`, `serialize`, …) to N(M). A fixture decides this before
the closed list ships.

### 2.5 Option V: visibility (deferred)

**Deferred under producer-first.** V was the precision lever for occurrence mode. Under
producer-first, occurrence mode applies only to the gaps the producer leaves unsettled
(section 0), and on a checkout with an incomplete inventory the fallback doesn't narrow by name
at all. Whether V is still worth an owner decision is measured after #1690's slice 5 and R1.
The rule is kept here for that decision.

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

### 2.6 Deferred: a Cargo-linkage irrelevance proof

The previous revisions proposed ruling an incomplete alias input irrelevant to M when no Cargo
target links both a target containing the input and a target containing a file of M. That
proof is **deferred** (coordinator, 2026-12-19, after Prime's HOLD at `4e2d247b`):

- incomplete alias inputs keep the plain #1688 fallback ([section 2.4](#24-when-nm-is-open));
- under producer-first the proof is largely moot, since rust-analyzer's evidence already
  reflects the effective linkage it resolved against;
- the owner's sound-only ruling of 2026-12-19 stands: no blanket exclusion of unbuildable or
  unknown packages.

**Requirements for any future linkage proof.** It must **pin effective linkage positively**:
prove that the linkage and membership inputs of the selected compilation scope are covered by
the pin, and fall back when they aren't. These cases defeat a graph read from retained
manifests:

1. **Ambient configuration.** Two checkout packages, the same sources and manifests, no
   checked-in Cargo configuration and no declared dependency. Setting only
   `RUSTFLAGS="--extern provider=…"` turns an unresolved import into a successful
   `pub use provider::Original as Renamed;` (Prime, offline Cargo check). Checked-in
   `[build] rustflags` with `--extern` does the same, and so can configuration outside the
   checkout or ignored inside it. Documenting such inputs as a limit doesn't prove separation.
2. **The reflexive incomplete input.** If a package that contains an incomplete input links
   every target, then that input's own target links both itself and M, so the input is always
   relevant. A proof that rules out an unrelated member's unread document or `OUT_DIR` include
   must distinguish incomplete alias bytes from incomplete linkage or membership, and prove the
   latter complete independently.
3. **The bridge.** A bridge target links both M's provider and a helper whose unproved
   `include!` defines an alias-introducing macro. The bridge's path dependency is in a
   git-ignored `vendor/`, present at build and absent from the snapshot. Dropping the bridge
   for its missing manifest erases the only shared target. A missing file or a parse failure is
   not evidence of exclusion.
4. **Producer linkage.** While a selected producer covers any Rust document of the revision,
   its linkage isn't captured, so no syntactic linkage proof may be used. Producer-first
   settles those documents instead.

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
| An invocation of any macro that #1738 and #1788 don't prove | Always, for every target. Narrowing by its chain summary is deferred ([section 2.3](#23-macro-definition-chains)): a re-exported or renamed import can bind the invocation to a definition the name-keyed summary doesn't cover. |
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
| Sites or items that macro invocations produce | No. Every unproved macro invocation counts, and one in item position in M opens N(M); narrowing is deferred (section 2.3). |
| Derive inputs | They are measured items. Helper attributes match by name, literals included. |
| Reach sites (`#[path]`, `include!`, Cargo path dependencies) | By their resolved file, never by name |
| Sites that a proc macro or an out-of-checkout macro hard-codes, with no spelling in the checkout | No. This is the `rustNames` limit ("macros … remain uncertain"); see [question 3](#12-questions-for-the-owner-and-supervisor). |
| Implicit uses (operators, `Deref`, `Drop`, method resolution with no spelling) | Not sites in either evidence source |

## 4. Measured unproven sites

#1688 counts, for an inbound answer:

- every residual or unresolved site in S, because it "could reach any destination";
- every mapped site whose targets aren't proved, including sites already mapped to M with a
  stale or residual proof.

Under producer-first, most sites in producer-covered documents already carry a fresh producer
binding, and #1688 classifies those as bound. This section concerns the rest: sites no fresh
producer binding proves. On this repository's installed index that is still 868 unresolved
sites under `src/`, with rust-analyzer selected. It narrows only the **membership of sites
with no target in M**. It never changes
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

- **Producer settlement comes first** ([section 0](#0-producer-first)). For Rust it rests on
  R1 alone: #1793 withdraws Rust phase-1 reference credit and keeps the rows. Non-Rust credit
  is unchanged. Located skips, unlocated
  blockers, caps, exclusions and a stale or pending basis still block credit. Whole-document
  blockers make the whole document uncovered, and the whole document is then probed
  ([section 7](#7-non-rust-documents-and-whole-document-causes)).
- **Credit and inventory are independent.** A settled gap is no longer a gap, but its text
  still feeds the alias inventory, including the definition-body scan, that the fallback uses
  ([section 2](#2-the-targets-names-nm)).
- **Recorded producer sites keep their #1688 classification**, bound or unproven. C3 generated
  uses become rows of the relation from slice 5, like phase-1 occurrences. Section 4 only
  decides whether an unproven candidate with no target in M belongs to M's relation.
- **The fallback's mode is chosen per document, from the selected producer's coverage**
  ([section 1](#1-what-a-hidden-site-must-spell)). In a checkout without an imported producer,
  every document is in path mode.
- **#1684's own `referenceCoverage` on call lists and graphs** keeps its name probe
  (`Probe::Reference` with the declaration's name). It takes the same producer settlement and,
  for the fallback, two refinements: keep string literals in non-inert attributes, and apply
  the alias closure. Every unproved macro invocation counts, as in section 3. Whether they land in the same change is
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
- **Pass A: the inventory,** once per pin, memoized in the core.
  - **What it reads:** the whole pinned text of every selected Rust document (25.7 MB on this
    repository), one document at a time, through the admitted snapshot read.
  - **Includes:** proved `include!`s are followed under #1738's bounds (4 edges, 64 lookups,
    8 MiB, 16,384 merged words).
  - **Deadline:** checked before each document and every 1,024 grouped rows.
  - **Caps:** 16,384 alias pairs and 4 MiB of retained inventory bytes, charged as they are
    kept.
  - **If the deadline cuts it,** the memo isn't kept. The answer fails retryable, and the next
    answer starts again.
- **Macro definitions (live inventory scan):** at most 1,024 definitions and 8 MiB of
  definition bodies, read as part of pass A, with the deadline checked at each definition.
  Past these bounds, the inventory is incomplete. No chain summary or merge is computed: the
  name and flag projection is deferred.
- **Closure:** a worklist that sees each name and each pair once, with the deadline checked
  every 1,024 steps. It stops when the worklist is empty or the name cap is reached.
- **Pass B: the probe.** It reads each searched document's uncovered bytes once more, one
  document at a time, with the same include bounds.
- **Producer settlement (section 0):** decided at import, not on read.
  - **At import:** staged admission validates the bounded R1 accounting with the sidecar,
    under the run's existing `BatchLimits`, and routes each represented use to its admitted
    row or deduplication. It then publishes an exact-gap reference credit for each gap that
    passes, atomically with the facts. Failing, capped or absent accounting publishes no
    credit.
  - **On read:** the answer reads only that current seal for its pin, in one grouped read,
    with the deadline checked every 1,024 grouped rows. It never reads the withdrawn #1684
    Rust seal (#1793), and never recomputes from slice 3's C5 counts. Nothing is re-validated
    on read (#261). Corruption found on read is typed corrupt, as for any stored fact.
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

This is **a script estimate for this repository, not a measurement**. The first part
estimates producer settlement, and the table below it estimates the fallback probe.

### Producer first, with rust-analyzer selected

Of the 775 documents that have opaque regions in this approximation, the gap kinds each one
holds put it in one of four groups. The approximation reads token trees, not rust-analyzer's
actual expansion or the R1 accounting. So it is a best case: it assumes every whole-trigger
gap in a group earns R1 credit. The build measures the real rates.

| Group | Documents | What settles or drops them |
| --- | ---: | --- |
| Only inert built-in attributes | 65 | The name-independent rule ([section 2.4](#24-when-nm-is-open)). No producer is needed, and it works with N(M) open. |
| Whole-invocation triggers (plus inert attributes) | 46 | R1, with slice 5 for generated-use rows |
| Also sub-trigger gaps (format captures, named arguments, `matches!` patterns) | 476 | R1 and R2, which is deferred |
| Also a gap no producer proof covers (`macro_rules!` bodies, derive-helper or `doc` attributes) | 188 | The fallback probe |

This repository's inventory is incomplete, because of the fixture packages' `OUT_DIR`
include and proc-macro crates (section 2.2). So N(M) is open, and the fallback can't narrow by
name: every unsettled gap document counts for every target.

| Stage | Gap documents for a typical inbound answer |
| --- | ---: |
| Today (#1688) | about 775 |
| After #1793 and the fallback's inert-attribute rule, before R1 | about 710: the 65 inert-attribute documents drop |
| **R1 only** (no R2) | **about 664**: the 46 whole-trigger documents also settle |
| R1 and R2, if R2 is later proved for every sub-trigger gap | about 188 |

- **The 710 is not #1793 alone.** It assumes the fallback's name-independent inert-attribute
  rule (section 2.4) has landed; #1793 alone leaves about 775.
- **Without R2, most of the 775 → 188 improvement doesn't survive.** R1 alone reaches about
  664, a 14% cut, because 476 of the documents also hold format-capture or `matches!` gaps,
  and those stay on the fallback.
- **Per Prime, the 476 aren't counted as attainable** until R2's cases are covered by emitted
  evidence.
- **On a checkout whose inventory is complete,** the fallback probe narrows those 664 by name
  instead (the table below).

The **`unprovenSites`** count is separate. With N(M) open on this repository, section 4 is
off, and the sites no fresh producer binding proves (868 under `src/` on the installed index)
stay unproven for every inbound answer. So answers here stay `partial` even when every gap is
settled. The build measures this first.

### The fallback probe

This must be remeasured after #1788 lands and the conservative fallbacks here are settled. A
token-level script approximates the opaque regions, the declarations and the rules, and leans
conservative: it counts fields and parameters as declarations, and uses a crude visibility
test without the effective-visibility rules. The
sample was 120 random single-file targets under `src/`, with the whole checkout (823 Rust
documents) as S. Today every target gets all 775 documents that have opaque regions in this
approximation. These figures apply to the gaps the producer leaves unsettled, on a checkout
whose inventory is complete.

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
- **These rows predate deferring macro-invocation narrowing.** They matched names inside
  unproved macro invocations. With every unproved invocation now uncertain
  ([section 2.3](#23-macro-definition-chains)), the 91 documents that hold one count for every
  target. The most common are `thread_local!`, `cfg_if!`-style macros, the local
  `selected_ensure!` and `tokio::select!`. The script's `if!` entries are the `!` operator,
  which #1788's C1 stops reading as a macro. Under the script's masks, the after-#1788
  medians become **approximately** 98 in path mode (p25 92, p75 108, none at 0) and 340 in
  occurrence mode.

  These are approximations. #1788 B3 already lists `std`'s `thread_local!` and qualified
  `tokio::select!`, and whether an invocation is actually proved depends on its context
  (imports, shadowing, nested checks). So the real figure is lower where those proofs hold.
- **In path mode** (no producer), a typical target goes from about 775 to about 98 gap
  documents after #1788 with this deferral (about 22 with narrowing), before fallbacks.
- **In occurrence mode, common field and method names dominate**: `path`, `name`, `kind`,
  `id`, `language`, `key`. Without V, about 60% of the documents remain. With V, a typical
  target keeps about 19.
- **Directory targets** have larger name sets and keep more.
- **The benchmark corpus** has a similar shape (693 partial of 740 Rust documents). It should
  see similar proportions, with the mode set by whether its producer covers each document.
- **`unprovenSites`** was not estimated; the build measures it, together with how often
  N(M) falls back. Without [section 4](#4-measured-unproven-sites), no inbound answer here can
  be `complete`, whatever the gaps.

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
6. **Producer-settled whole-trigger gap.** A `json!` or user-macro invocation gap. D has
   fresh coverage, the trigger's R1 record shows every use represented or excluded with none
   blocked, and each represented use matches an admitted row. The gap is not a gap document.
   A row in it with a target in M is a site, and the answer shows it as one.
7. **Settled with N(M) open.** On a checkout with an unread document elsewhere, a
   producer-settled gap stays settled. Only the unsettled gaps fall back.

**Negative cases (stay `partial`, or fall back):**

- **Producer first:**
  - D's coverage is stale, pending or historical: the gap is not settled and takes the
    fallback.
  - Prime's #1793 cases, with only phase-1 credit and complete, all-zero #1690 accounting: an
    unresolved `keep!(Present)`, and `format_args!("{Present}")` with an imported `const`. Not
    settled.
  - No R1 record, an older driver, or a capped or unsupported record: not settled.
  - R1 shows a blocked use (unresolved, unrepresentable, or an unproved label or capture
    role), or `eligibleUses` ≠ `represented + excluded`: not settled.
  - A represented use with no matching admitted row: not settled.
  - A nested or delegated trigger carrying an unresolved use, inside a `complete` outer
    expansion: not settled.
  - A located skip, or an unlocated blocker: not settled.
  - The trigger's expansion is `unobservable` (a built-in derive), `expandError`, `depthLimit`
    or `capped`, or a nested trigger isn't complete: not settled.
  - `uses` ≠ `descended`, `unresolvedLocal` > 0, `unrepresentedCalls` > 0, or a generated use
    with a typed skip: not settled.
  - Before #1690's slice 6, a would-be generated-member target: not settled.
  - Sub-trigger gaps (R2 is deferred): the resolved and unresolved `matches!` pair, the
    resolved and missing implicit-capture pair, and a named-argument label control. All take
    the fallback.
  - A gap that no trigger equals (a `macro_rules!` body, a derive helper): the fallback.
  - The previous section 2.6 counterexamples stay as fixtures. They are now expected to fall
    back: ambient `RUSTFLAGS=--extern`, checked-in `[build] rustflags`, the reflexive
    incomplete input, and the git-ignored vendor bridge.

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
- **Macro chains** (every unproved invocation counts; narrowing is deferred):
  - trellisbot's case: `leaf!` spells `$crate::provider::Original`, is re-exported as
    `exported`, and is imported as `relay` in the only searched file, alongside an unrelated
    `macro_rules! relay` elsewhere. `relay!()` counts. A future narrowing must keep this
    fixture, with every definition outside S and no unrelated incomplete input masking it.
  - Prime's `assemble!` case: a facade outside both M and S defines
    `macro_rules! assemble { ($v:vis, $verb:tt, $m:ident, $n:ident, $join:tt, $a:ident) =>
    { $v $verb crate::$m::$n $join $a; }; }` and invokes
    `assemble!(pub, use, provider, Original, as, Renamed);`. M is `provider.rs`, and the only
    searched file holds a proved `vec![crate::facade::Renamed]` as its only witness. There is
    no other incomplete input. The unproved invocation's tokens hold `use` and `as`, so the
    inventory is incomplete, N(M) opens, and the answer falls back. Two controls:
    - the same tokens passed to a proved macro;
    - an unproved invocation whose tokens hold no binding keyword, with no checkout
      transcriber holding one.

    Neither makes the inventory incomplete on this account.
  - trellisbot's `mount!` case: `mount!(renamed, mod);` in a crate root outside M and S, with
    the `#[path = "provider.rs"] $kw $name;` transcriber above. M is `provider.rs`. The
    consumer's gap names `renamed::Original` inside a proved `vec!` and is kept. There is no
    other reason to open N(M). The invocation's `mod` token and the transcriber's `path`
    attribute make the inventory incomplete, N(M) opens, and the answer falls back.
  - A transcriber-only control for the import-rename branch: an unproved invocation whose own
    tokens hold no binding keyword, of a checkout macro whose transcriber writes
    `$v use crate::$m::$n as $a;`. The keyword is only in the transcriber, and the inventory is
    still incomplete.
  - Prime's `thread_local` case: a checkout macro `leaf` that emits `pub struct Original;`,
    imported into M as `thread_local`. `thread_local!()` places `Original` in M without
    spelling it there, a facade glob re-exports it, and a consumer names
    `crate::facade::Original`. The shadowed `thread_local!` is unproved, so N(M) is open and
    the answer falls back. A control uses a proved `std` `thread_local!` with B3's nested
    checks.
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

> **Producer first.** A `reference` gap of a Rust document is settled by the producer when all
> of these hold:
>
> - the document's selected rust-analyzer coverage is fresh at the pin;
> - the gap equals one trigger;
> - a versioned, complete in-region use accounting from the driver covers every source and
>   expansion use of that trigger and its nested and delegated triggers;
> - every use is routed to an admitted row, a deduplication or a proved exclusion, with none
>   blocked.
>
> #1684's phase-1 credit does not settle a Rust gap (#1793). A settled gap is not a gap
> document. Its references are the producer's rows.
>
> **Inbound gaps name the target.** For Explore `in` and observed `users`, a searched Rust
> document whose source text was read is a gap document only when its unsettled text could
> hold a site that reaches M. That text is its `opaqueMacros` regions, or the whole text for
> any other cause. A site could reach M when the text holds:
>
> - a name of M;
> - a glob, or a path of keywords only;
> - `Self` in an impl or trait of M;
> - an invocation of any macro that #1738 and #1788 don't prove;
> - a reach to a file of M;
> - where a producer covers the document, a tuple-field access of M's tuple type.
>
> Literals, comments and macros are read under #1738's rules, as amended by #1788.
>
> **The names of M** are:
>
> - its declarations that another file can name;
> - its module, crate and macro names;
> - the identifiers in its own uncovered text;
> - every alias of any of them, keyword-sourced aliases included, with no edge limit.
>
> Aliases are read from the pinned text of every selected Rust document, and the text of
> every checkout macro definition body, whatever M, the searched documents or producer credit
> are. A nested macro invocation is never followed by name.
>
> The answer counts every unsettled uncovered region and every residual site, as before, and
> the note says why, when any of these holds:
>
> - the names can't be bounded;
> - M invokes, in item position, a macro that #1738's identity rules or #1788 B3 don't prove.
>   A proved `std` `thread_local!` is the only exception;
> - an input that could hold an alias has no proved pinned bytes;
> - a readable input can emit text the scan can't see: a checkout proc macro, `$m!`
>   forwarding, identifier building, a non-literal `include!`, or a definition past the
>   bounds;
> - anywhere in the revision, an invocation of a macro that #1738 and #1788 don't prove, whose
>   tokens contain a non-raw `use`, `as`, `extern` or `mod`, or carry a `path` attribute, or
>   any checkout macro definition's transcriber does.
>
> Narrowing macro invocations by name or by chain summary is deferred: every invocation of a
> macro that #1738 and #1788 don't prove counts.
>
> Producer-settled gaps stay settled, and gaps that a name-independent rule rules out don't
> count.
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

**Ratification.** The parts in the sound-probe direction that #1674, #1684 and #1738 set can be
ratified by the supervisor under the owner's amendment-ratification delegation (2026-11-08):

- the producer settlement of section 0, which implements the owner's producer-first ruling of
  2026-12-19 over #1684 and #1690 proofs;
- sections 1, 2.1–2.4, 3 and 5.

R1 is a versioned driver protocol and reader addition, with its own release, qualification
and amendment. R2 is deferred. Two parts
go to the owner, because they change what was ruled or what `complete` rests on: section 4,
which narrows #1688's membership of unknown sites, and question 3. Option V and the linkage
proof are deferred.

## 12. Questions for the owner and supervisor

1. **Section 4: narrow the membership of unknown sites by the same name proof?**
   - **What it covers now:** under producer-first it applies only to sites that no fresh
     producer binding proves, and only when N(M) is closed. Sites mapped to M are kept, and
     witnesses come from recorded kinds and full paths.
   - **Recommended:** yes, but it is moot on this repository while its inventory is
     incomplete. It could be decided after R1 is measured.
2. **Option V: deferred** ([section 2.5](#25-option-v-visibility-deferred)). Under
   producer-first it touches only unsettled gaps in occurrence mode. Recommended: drop from
   this change, and re-measure after R1.
3. **The macro limit.** Sites that a proc macro, or a macro from outside the checkout,
   hard-codes into the calling crate with no spelling anywhere in the checkout. Producer-first
   narrows this to unsettled gaps: a proc macro whose expansion rust-analyzer observes
   completely is accounted by R1. For the rest, are such sites covered by `rustNames`
   ("macros … remain uncertain"), or does references need a `procMacros` limit code (a
   catalog change and a `toolVersion` bump)? Recommended: `rustNames`, stated in the
   amendment.
4. **Order:** decided, as in the build order at the top.
5. **#1684's call-list `referenceCoverage`:** apply the same producer settlement, and for the
   fallback the attribute-literal and alias-closure refinements, in the same
   change? Recommended: yes.
6. **Phase-1 credit:** answered by Prime at `ef1a1da7`. It doesn't guard against unemitted
   names, and [#1793](https://github.com/SquashMerge/trellis/issues/1793) withdraws it for
   Rust.

**Ruled (owner, 2026-12-19):**

- **Sound only.** No blanket exclusion of unbuildable or unknown packages; the earlier
  question 6 was answered no.
- **Rust completeness is producer-first** ([section 0](#0-producer-first)).

**Deferred (coordinator, 2026-12-19):** the Cargo-linkage irrelevance proof
([section 2.6](#26-deferred-a-cargo-linkage-irrelevance-proof)).
