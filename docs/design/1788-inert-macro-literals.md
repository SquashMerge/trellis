# Design: literal-inert macros for the completeness probe (#1788)

**Status: proposed, for design review before building** (owner rule of 2026-12-19: soundness
work gets a reviewed design note first). Nothing here is built.

Revised after the owner's ruling of 2026-12-19 that Rust completeness is **producer-first**.
Where rust-analyzer positively proves a macro region, under #1690's C5, that proof settles
the region. The syntactic rules in this note are the **fallback** for regions it doesn't
settle. Section 2 says where each applies.

Section 8 holds the proposed contract text. Section 9 lists the decisions that need the owner.

## 1. Problem

[#1762](https://github.com/SquashMerge/trellis/pull/1762) (issue #1738) made the
unmeasured-source probe sound. One of its rules is that every string literal inside a **user
macro** may hold any name, because the macro could forward it to `include!`. A user macro is any
macro that isn't a proved entry of the closed list. That covers the document's own
`macro_rules!` and any ecosystem macro not on the list
([amendment](../amendments/mcp-readonly-pilot-contract/1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region),
"Any other macro"). So every document that passes a literal to such a macro counts in every
incoming-calls answer and every caller graph, whatever the target is.

In the 2026-12-19 agent benchmark (aggregate figures from #1788):

- `complete` calls answers fell from 8 to 0 in one arm, and from 13 to 9 in the other;
- one callers question went from `complete` in 12 of 12 trials to 0 of 20;
- agents then grepped to confirm, at about 0.4–0.9M tokens per run.

On this repository the gap floor is about the same: roughly 26 documents, measured as in
section 6. The causes are ordinary macros: `tokio::select!`, `tokio::join!`, the local
`selected_ensure!`, `control_ensure!`, `changed!`, `measured!` and `expired!`, and a
test-generating `per_tool!`.

**The goal is unchanged: no false `complete`, ever, under [T00](../local-topology.md#t00--threat-model).**
The repository's content is untrusted. Every counterexample from #1762's six review rounds must
stay `partial`. The bar for a counterexample stays the same: a program stable rustc accepts.

## 2. Producer-first: where rust-analyzer settles a macro region

By owner ruling (2026-12-19), a Rust macro region is settled by rust-analyzer's own expansion
wherever the producer covers the document at the pin with a positive proof. The syntactic
rules in sections 4–8 then never see that region. They apply only to the regions the
producer doesn't settle.

### 2.1 What settles a region: #1690's C5 credit

#1690 ([design](1690-producer-callness-and-reference-paging.md)) already defines the proof.
For the regions it credits, it gives #1788 everything it needs, and more:

- **Every macro is covered,** not only literal-inert ones: cross-document macros, ecosystem
  macros, and proc macros with a working server.
- **Outgoing calls are settled too,** which the rules in this note never do.

A region is settled when its `callee` gap G earns credit under
[C5, "call coverage needs a positive proof"](1690-producer-callness-and-reference-paging.md#c5-call-coverage-needs-a-positive-proof).
That needs all eight clauses:

1. the document's extension is `complete`, with its trigger inventory present;
2. exactly one trigger T has a range equal to G's;
3. T's expansion, and every trigger nested in it, is `complete`;
4. T's `uses` count equals its `descended` count;
5. T has no `unresolvedLocal`, and every `generated` record of T was admitted without a skip;
6. T's `unrepresentedCalls` is 0;
7. no located skip intersects G, and no unlocated skip blocks the document;
8. phase 1's reference credit holds for the same region. This is #1684's region settlement
   ([reference coverage](../amendments/mcp-readonly-pilot-contract/1684-producer-references-in-native-gaps.md#reference-coverage)):
   the current selected producer and basis, authenticated `Covered` input, and complete
   reference-use settlement.

**The facts and proofs behind the credit:**

- **[A1](1690-producer-callness-and-reference-paging.md#a1-where-the-data-comes-from-in-rust-analyzer)**
  records, per trigger: the trigger inventory; the expansion status; the `descended`,
  `uses`, `unresolvedLocal` and `unrepresentedCalls` counts; and the origin and call-ness of
  each expanded token.
- **[C1](1690-producer-callness-and-reference-paging.md#c1-producer-calls)** admits
  `source`-origin producer calls. A call to the target written inside a macro's arguments,
  such as `selected_ensure!(check(x), "…")`, is a row.
- **[C3](1690-producer-callness-and-reference-paging.md#c3-generated-uses-ownership-and-proof)**
  admits `definitionBody`- and `generated`-origin uses. A call that a macro body emits, such
  as `target() + $x`, is a row with the anchor range. Its proof is the `generatedUse` claim,
  and one proof wins per row.

So in a credited region, every call to the target is an admitted producer row. The region
can't hide one, and the name probe doesn't read it.

**Which slice provides what:**

| Slice | Provides |
|---|---|
| 2 (#1731) | The driver emits A1's data. No pin lands. |
| 3 | The reader, validation, storage and the v2 pin. The data is stored, and no facts are published yet. |
| 4 | C1 producer calls. |
| 5 | C3 generated uses and **C5 credit**. Credit first exists here. |
| 6 | C4 generated members. Until slice 6, a use whose target would be a generated member blocks its region. |

**Where credit applies.** Per C5's "What credit does" and the owner's answer (7) on #1690, a
credited G leaves #1674's call `completeness.gapDocuments` **only for explicitly scoped
reads of the subjects it covers**: the standalone incoming and outgoing call lists, and
Explore's calls sections. Native traversal, counts and labels stay distinct.

**Call graphs don't get C5 credit in phase 2.** They take it only with Phase 3's
"completeness per hop". That is my reading of #1690, and the supervisor should confirm it.
Until then, a caller graph's documents are judged by the fallback (2.2), even on a checkout
where the producer runs.

### 2.2 Where the fallback applies

Sections 4–8 apply, per region, to every `callee` gap of a document in an answer's scope
that has no C5 credit for that read:

- **No producer:** none is configured, the language has no selected producer, or the
  producer isn't qualified for the target.
- **Coverage not current:** it is stale, pending or missing at the pin, or the document's
  extension is capped, `bare` or absent.
- **No proof for the region:**
  - an inactive `cfg` or feature, so the trigger doesn't expand;
  - a proc macro with no server, or a build script that failed (`expandError`);
  - `unobservable` derives, or `depthLimit` or `capped` expansions;
  - unresolved locals, unrepresented calls or skips;
  - a would-be generated-member target before slice 6.
- **Gaps with no trigger:** a `macro_rules!` body gap is one. This matters for A below: the
  body of a local macro is always probed by the fallback, so a name the body spells still
  counts.
- **Reads C5 doesn't credit:** call graphs, until Phase 3.

The two compose per region. Credited gaps leave the answer's inventory. The #1738 probe, with
this note's rules A–C, runs over the gaps that remain.

The identity scan still reads the whole document text. A document leaves `gapDocuments` when
no remaining region could hold a site. Since credit only removes regions, the two together
are sound when each is.

### 2.3 The cross-document `selected_ensure!` question

- **On this repository,** rust-analyzer is configured and covers most Rust documents. Its
  `selected_ensure!` invocations are fn-like `macro_rules!` triggers that expand completely.
  - **Standalone call lists:** after slices 3–5, the nine documents that import it should
    earn C5 credit. Decision D (section 9) is then **moot here** for those lists, as long as
    the documents' coverage is current and complete. The slice-5 re-measure should confirm
    this, because some documents here have failed or partial semantic coverage today.
  - **Caller graphs:** those documents stay on the fallback until Phase 3, so they still
    count there.
- **On producer-less checkouts,** and for documents the producer doesn't prove, the case
  remains exactly as section 6 estimates.
- **The cross-document resolver** (section 9, D) is still sound to build, but it is worth
  much less now:
  - it would help only producer-less checkouts, failed or stale documents, and call graphs
    before Phase 3;
  - it needs a bounded resolver across documents, with its own design.

  I recommend filing it as a **deferred follow-up**. Decide after the slice-5 re-measure,
  and after Phase 3 settles graph completeness.

### 2.4 Build order

1. **#1690 slices 3, 4 and 5 first.** They settle the regions the producer covers, for every
   kind of macro, in both directions.
2. **#1788 A–C after, or in parallel** if a builder is free.
   - They are cheap and independent: the scanner and identity code in
     `src/store/unmeasured.rs`, plus fixtures. They need no producer data.
   - #1690 slice 5's credit acts on which regions are read, so the two meet only where the
     inventory is chosen. A rebase settles that.
3. **#1788's re-measure is reported both ways:** producer-less (the native index only, as in
   section 6) and with the producer after slice 5.

## 3. What doesn't change

- **Outgoing calls and callee graphs** (`Probe::CallWithin`). Every user-macro invocation in a
  declaration stays a gap, whether inert or not. A macro can emit a call without any literal:
  - from a fixed name in its body, such as `($x:literal) => { target() + $x }`;
  - or from an identifier it is given, such as `($f:ident) => { $f() }` used as
    `relay! { target }`.

  Prime showed both in #1762 round 4 (c). Being "literal-inert" says nothing about calls.
- **Identifiers in an invocation always count.** An inert invocation has its literals blanked,
  exactly as a trusted list macro does. Every other token stays in the calls and references
  masks and is matched by name. So `relay! { target }` keeps a gap for incoming `target`.
- **The rest of #1738 stays:**
  - the `include!` rules and their bounds;
  - the identity scan: rebinding, grouped `use` trees, the 4 KiB window, inherited scope;
  - the `${concat}` and `concat_idents!` document guard;
  - uncertain token boundaries;
  - placeholders kept in the references mask;
  - every existing list entry and its qualification rule.
- **No stored fact, input, output shape or catalog text changes.** `toolVersion` is unchanged,
  as it was for #1738.

## 4. Proposal

There are three independent parts. Each is sound on its own and can land on its own:

- **A:** literal-inert local macros;
- **B:** additions to the known-crate list;
- **C:** two precision fixes to the existing scan.

All three are the producer-first **fallback** (section 2): they read only regions without
C5 credit.

Section 9 has a fourth part, D: cross-document macros. It is not proposed for building
without an owner decision.

### A. Literal-inert local macros

A **literal-inert** macro is one that can't turn a literal in its invocation into anything but
a literal: not part of an identifier or path, and not included source. A literal in an
invocation of a literal-inert macro is then treated as a literal in a trusted list macro is.
Both masks blank it, and the references mask keeps its `{…}` placeholders. It never sets the
region's "string kept as code" mark (`code_string`), so it doesn't make the document hold
"any name".

#### A1. Local definitions

A **local definition** of `m` is a `macro_rules! m` that meets all of these:

1. It is written in this document's own text, outside every macro invocation's token tree and
   outside every `macro_rules!` body. A definition inside a token tree is macro-expanded, for
   example inside `cfg_if! { … }`, a user macro or another definition's transcriber. Its
   scope and shadowing follow other rules, so it makes `m` **untrusted** in the document.
2. Its only outer attributes are on a closed list: `#[macro_export]` without arguments,
   `allow`, `expect`, `warn`, `deny`, `forbid`, `doc`, `rustfmt::skip` and `clippy::…`.
   - `cfg` or `cfg_attr` may remove the definition, so the invocation would resolve somewhere
     else.
   - `#[macro_export(local_inner_macros)]` makes the body's macro names resolve at `$crate`.

   Any other attribute makes `m` untrusted.
3. The document's whole-text scan finished without an uncertain token boundary. Otherwise a
   definition could hide in the unread tail, so no name in the document is inert.
4. The document is not poisoned, either itself or by inheritance through an includer (#1738
   "Identity"). A poisoned document has no inert macros. Inertness depends on the transcriber's
   listed macros being proved, and a poisoned scope proves none.
5. `m` is not a listed name (`format`, `json`, `include`, …), and the document has no
   `macro m` item (`decl_macro`). A listed name that the document redefines stays untrusted
   under the existing rule. This note doesn't open that case.

If a document has any definition of `m` that fails a rule, or that A3 doesn't find inert, then
`m` is untrusted everywhere in that document.

#### A2. Which invocations resolve to a local definition

The invocation must be unqualified (`m!`). It resolves to a local definition only when its
offset lies inside the **textual scope** of a local definition of `m`. That scope runs from
the end of the definition to the end of the innermost `{…}` block that encloses it, or to the
end of the file for a definition at file level.

- Rust looks up an unqualified macro name in textual scope first. It turns to path-based
  scope (`use` imports, globs, `#[macro_use]` preludes, `#[macro_export]`) only when
  textual scope has nothing. So inside the scope, a `use other::m;` or a glob can't capture
  the invocation. That holds for the `pub(crate) use m;` re-export idiom too.
- A macro-expanded `macro_rules! m`, such as one from a user macro or an `include!` written
  between the definition and the invocation, can't shadow it. Rustc rejects that program
  with E0659, "macro-expanded `macro_rules!`s may not shadow existing macros" (RFC 1560).
  **The builder confirms this with stable rustc before relying on it.** If rustc accepts the
  shadow, the fallback rule is this: an invocation of an untrusted macro, or an `include!`,
  in item or statement position after the definition ends textual-scope trust from that
  point.
- Every definition of `m` in the document must be inert (A1), so a nearer redefinition
  changes nothing.
- These invocations stay untrusted:
  - a qualified one: `crate::m!`, `self::m!`, `$crate::m!`, `super::…::m!`;
  - one before the definition;
  - one outside the definition's block, for example a definition in one function and the
    invocation in another;
  - one after an inline `#[macro_use] mod` that holds the definition. The strict block rule
    treats it as out of scope, which is conservative.

  All of these resolve through path-based scope, which this reader doesn't follow.
- **Cross-document:** an invocation that relies on a definition in another document stays
  untrusted. That covers a parent file's definition before `mod this;`, a `#[macro_use] mod`,
  `use crate::store::selected_ensure;` and `#[macro_export]` paths. See section 9, D.

#### A3. When a definition is inert

Each arm is parsed into a **matcher** and a **transcriber**, with the region scanner's own
tokenizer:

- comments are blank;
- literals, raw identifiers and lifetimes are single tokens;
- `!=` is one token, distinct from `!`;
- delimiters are balanced.

The matcher gives each metavariable its fragment kind. The kinds fall into three classes:

- **wild:** `tt`. It can be any single token, including `!`, an identifier or a whole group.
- **name:** `ident`, `path`. It can stand before a `!` or a `::`.
- **atom:** `literal`, `lifetime`, `expr`, `expr_2021`, `ty`, `pat`, `pat_param`, `stmt`,
  `block`, `item`, `meta` and `vis`. Each is substituted as one opaque nonterminal. It can't
  merge with its neighbours into a new macro path. Any invocation inside it was parsed from
  contiguous tokens of the caller, so the scan saw it there.

A definition is **inert** when every arm's transcriber meets all of T1 to T7. In these rules,
"adjacent" means next to it in the same delimited group, after flattening repetitions:

- the tokens before and after a repetition are adjacent to the first and last tokens of its
  body;
- the body's last token is adjacent to its first token, or to the separator between them;
- with zero repetitions, the token before the repetition is adjacent to the token after it.

- **T1. Every invocation it writes is proved.** Every `path !` with a fixed path (no `$` in
  any segment) names one of these:
  - a listed macro, proved under the document's identity (#1738: unqualified and
    unshadowed, or qualified by exactly its own crate);
  - a part-B macro, qualified by its crate;
  - an unqualified local macro `n` (A4).

  These are never proved here, even though some are on the list:
  - `include`, `include_str`, `include_bytes`, `concat`, `env`, `option_env`,
    `concat_idents` and `macro_rules`;
  - any proc macro;
  - any other name.

  Some of those are harmless on their own; `concat!` only makes a string. The ban is wider
  than needed on purpose, as #1788 asks. It costs nothing measured here.
- **T2. No `!` follows a substitution.** Every `!` token in the transcriber is preceded by one
  of these:
  - a fixed identifier: the invocation case, judged by T1;
  - a keyword such as `if`, `while`, `return`, `match`, `in`, `let` or `else`, where it is the
    prefix operator;
  - a fixed punctuation token or group opening other than `::`, also the prefix operator.

  A `!` adjacent to a metavariable, a repetition, a `$crate` path or a closing delimiter makes
  the definition not inert. That rules out `$m!(…)`, `$crate::m!(…)` and `$p!(…)`.
- **T3. Wild runs are verbatim and isolated.** A `tt` metavariable may appear in only two forms:
  - alone, as `$t`, bound outside any matcher repetition;
  - as the whole body of a repetition, `$( $t ) sep op`, where the matcher binds `$t` as the
    whole body of a repetition with the same separator (or none). Separators that differ
    from the matcher's (`$( $t:tt ),*` emitted as `$( $t )*`) could join tokens the caller
    kept apart.

  The tokens adjacent to the run, before and after it, must each be a group boundary, `,` or
  `;`. That way a run is re-emitted in the caller's order. It can only join its neighbours
  where `,`, `;` or a group edge already separates them. An invocation inside the run was
  contiguous in the caller, so the scan judged it there.
- **T4. Name metavariables don't make a macro path.** A `$i:ident` or `$p:path` is not
  adjacent to a following `!` (T2 covers this) and not adjacent to a wild run (T3 covers
  this). A fixed `::` after one, as in `$i::json!`, is a path with a `$` segment, so T1
  rejects it.
- **T5. No metavariable expressions.** A transcriber with `${…}` (`${concat}`, `${count}`,
  `${index}`, …), `$$`, or a `$` that the parser can't classify is not inert. That includes an
  undeclared metavariable that isn't `$crate`.
- **T6. Attributes take no metavariables.** No metavariable appears inside a `#[…]` or `#![…]`
  in the transcriber. That rules out `#[path = $s] mod x;`, `#[doc = $s]`, `#[$m]` and
  `#[cfg_attr($c, …)]`. An attribute without metavariables is allowed, such as
  `#[tokio::test(flavor = "multi_thread")]` or `#[cfg(feature = "x")]`. A proc-macro
  attribute or derive in the transcriber sees the generated item exactly as if it had been
  written there. That is the existing stated `procMacros` limit, unchanged.
- **T7. It is read whole.** An unbalanced delimiter, an arm with no `=>`, a fragment kind not
  listed above, or a token the parser doesn't know makes the definition not inert.

The rules look only at the transcriber's token shapes and the matcher's kinds. They need no
macro-by-example engine.

#### A4. Transitivity, precisely

A transcriber may invoke an unqualified local macro `n` (T1) only when all of these hold:

- every local definition of `n` in the document comes **before** this definition;
- each of those definitions is in the same block as this one or an enclosing block;
- each of them is inert;
- or `n` is this macro itself (self-recursion).

Then wherever this macro's textual scope reaches, `n`'s does too. Macro names in a
`macro_rules!` expansion resolve at the invocation site, so the nested call can only reach
those definitions, or a macro-expanded shadow that rustc rejects (A2).

Because references point only backwards or to the macro itself, inertness is computed in **one
pass in source order**. The pass needs no fixpoint and has no cycles beyond self-loops.
`depth(m)` is 0 when `m` invokes no other local macro. Otherwise it is
`1 + max depth(n)` over the local macros `n` that it invokes.

Mutual recursion between two macros fails the "defined before" rule, so neither is inert. That
is a conservative loss. In practice, tt-munchers also fail T3.

#### A5. Bounds

These are per document read. The read happens once per answer, as #1738's regions are, and
for each `include!` target the walk reads.

| Bound | Value | Past it |
|---|---|---|
| Local definitions examined, in source order | 64 | The 65th and later definitions are not inert, so their names are untrusted. |
| Definition text parsed (matchers and transcribers, summed) | 64 KiB | The definition that crosses the bound, and every later one, is not inert. |
| Local-macro depth (`depth(m)`) | 8 | The macro is not inert. |

- **Work:** each definition is parsed once and checked once against already-decided
  definitions. The total is linear in the definition bytes read, so at most 64 KiB per
  document, on top of the whole-text identity scan #1738 already does.
- **Deadline:** no new check is needed. The analysis runs inside the document read, which the
  answer's deadline already brackets, and inside the include walk, which checks it at each
  lookup.
- **Determinism:** the outcome depends only on the document's bytes, so every answer that
  reads the document classifies it the same way.

#### A6. Included text

An included target's summary (`Spelled`) is built from its own scan. Its local macros count
only when its includer proves every name: the includer is clean, as #1738's inherited rule
already demands. Otherwise the target is read as poisoned, and A1.4 gives it no inert macros.

A macro the includer defines doesn't make an invocation in the included text inert. The
target's scan doesn't see that definition, so the invocation stays untrusted. That is a
conservative loss.

#### A7. Why this is sound

Take a program that compiles, and an invocation `I` of `m` at offset `p` that the scan marks
inert.

- **Resolution.** `p` lies in the textual scope of a local, non-expanded definition of `m`,
  so `I` expands with one of `m`'s local definitions (A2). All of them are inert.
- **No new invocations.** Each token of the expansion comes either from the transcriber or
  from a fragment of `I`. An invocation in the expansion is one of three kinds:
  - written whole in the transcriber, which T1 proves;
  - whole inside one fragment, meaning an atom or an isolated verbatim wild run (T3). Then it
    was contiguous in `I`, and the scan judged it at the call site by its own identity. An
    untrusted inner macro keeps its literals as code.
  - spread across a fragment boundary. That needs a `!` next to a substituted token, which T2
    and T3 forbid.

  By induction on expansion steps (A4), no step reaches `include!`, a proc macro,
  `concat_idents!` or an unproved macro.
- **No new identifiers.** Rust builds an identifier from a literal only with `${concat}`
  (T5 and the document guard), with `concat_idents!` (T1), or in a proc macro (T1; T6 for
  attributes, otherwise the `procMacros` limit). So each literal of `I` stays a literal.
- **Calls still found.** The expansion can call a fixed name from a transcriber. Every
  transcriber involved is in the same document, inside a `macro_definition` gap, so a name
  probe finds the name there and counts the document. It can also call an identifier passed
  in `I`, which stays in the calls mask at `p`. Outgoing calls are unchanged (section 3).

### B. Known-crate additions

#### B1. What "trusted" means

These are the same three properties the list already has:

- the macro's literal arguments stay literals, whether values, format strings, field names
  or patterns;
- identifiers in it are still matched;
- its invocation is still an outgoing gap only where a list macro's is (`(`, a kept literal,
  or a nested user macro).

A crate joins the list only when its documented macro contract treats every literal that way.
It must never pass one to `include!`, `include_str!`, `include_bytes!` or `concat_idents!`,
nor to a proc macro that reads files as code, nor build an identifier from it. As for
`serde_json` today, membership is a claim about the crate, by name.

#### B2. The new names are proved only when qualified

The existing list proves an unqualified name that the document doesn't define or import from
elsewhere. That leans on the stated limit for globs and `#[macro_use] mod`. Short names such as
`select`, `join`, `pin` and `span` are common in user code, so the new entries **don't get
unqualified trust**. They are proved only when written with exactly their own crate as
qualifier (`tokio::select!`, or `::tokio::select!`). An unqualified `select!` stays a user
macro, even with `use tokio::select;`.

To trust an unqualified name, the reader would need to know which inline module the `use`
is in, and it doesn't track that. It isn't needed on this repository, where every use is
qualified.

The new crates join `KNOWN_CRATES`, so all the #1738 rebinding rules cover them:

- `mod tokio`;
- `use crate::shims::tokio;`;
- `use helper as tokio;`;
- `extern crate helper as futures;`;
- a grouped leaf that brings in `tokio`.

Each of these poisons the document. Their names are never `listed()`. A local
`macro_rules! select` can't capture `tokio::select!`, so it doesn't need to untrust it.

#### B3. Proposed entries

| Crate | Macros (qualified only) | Why their literals are inert |
|---|---|---|
| `tokio` | `select`, `join`, `try_join`, `pin` | Branches and arguments are expressions, patterns and the `biased;` / `else` keywords. The internal proc macros count branches and clean patterns. |
| `futures` | `select`, `select_biased`, `join`, `try_join`, `pin_mut` | The same shapes as `tokio` (proc-macro `select`). |
| `tracing` | `enabled`, `span`, `trace_span`, `debug_span`, `info_span`, `warn_span`, `error_span` | Literals are span names, targets, field values and format strings, as for the listed `info!` and `event!`. |
| `log` | `log`, `log_enabled` | A level, a target and format arguments, as for the listed `info!`. |
| `anyhow` | `format_err` | A format string, as for the listed `anyhow!`. |

Two entries are not proposed:

- **`thiserror`, `serde`, `clap`:** these are derives with helper attributes
  (`#[error("…")]`, `#[serde(rename = "…")]`). Literals in attributes are already skipped
  under the stated `procMacros` limit, so they need no entry.
- **Optional, `candle_core::bail!`:** this is `Err(Error::Msg(format!(…)))`. It is used by one
  document here, so it's a narrow crate to put on a general list. It is a supervisor call
  (section 9).

### C. Two precision fixes to the existing scan

Both make the scan more exact. Neither trusts anything new.

- **C1. A keyword before `!` is the operator.** A single-segment path that is a strict or
  reserved keyword, such as `if`, `while`, `return`, `match`, `in`, `let`, `else` or `loop`,
  followed by `!` is the prefix `!` operator, not a macro name. Rust doesn't allow a keyword
  as a macro name unless it is raw. Today `if !(a || b.contains("x"))` inside a token tree
  reads as an untrusted `if!` macro, and its literal is kept as code.
  - A raw identifier (`r#if!`) stays a macro.
  - Weak keywords (`union`, `macro_rules`, `raw`, `safe`) are identifiers and stay macro
    names.

  T2 needs the same rule for `if !$cond` in transcribers.
- **C2. `macro_use` outside an attribute is an identifier.** The identity scan now reads
  every whole word `macro_use` as a possible `#[macro_use]`. When it can't find the next
  `extern` or `mod` item, it poisons the document. So `self.shadows.macro_use`, a
  `macro_use: false` field and `let mut macro_use` each poison their document.
  - **The fix:** read `macro_use` as the attribute only inside an attribute's brackets
    (`#[…]` or `#![…]`, at any depth, so `#[cfg_attr(x, macro_use)]` still counts), or inside
    a macro invocation's or definition's token tree, where a macro could put it in an
    attribute.
  - **Elsewhere,** rustc parses it as an ordinary identifier: a field, a variable, a method or
    a path segment.

## 5. What stays partial, and why

| Case | Why it stays partial |
|---|---|
| A macro defined in **another document**, such as `use crate::store::selected_ensure;`, `#[macro_use] mod macros;`, a parent file's definition or `$crate::m!` | Path-based resolution across documents, re-exports and globs isn't followed. The using document can't see the transcriber. Section 9, D. |
| A local macro that **forwards a literal to `include!`**, `include_str!`, `include_bytes!`, `concat!` or `env!`, directly or through a local macro | T1. Transitive forwarding is covered, at any depth up to 8. |
| A local macro that passes a **`$x:tt` or `$x:literal` into any of those**, or into a cross-document or unknown macro | T1. |
| **tt-munchers**, reordering macros, separator-changing repetitions and `$a $b $c` glue | T3. They can assemble an invocation the caller never wrote. |
| `$m!(…)`, `$crate::m!(…)`, `$i::json!(…)`, `${concat(…)}`, `${count}`, `concat_idents!`, nested `macro_rules!` | T1, T2, T5. |
| Metavariables inside attributes (`#[path = $s]`, `#[$m]`) | T6. |
| A definition with `#[cfg]`, `#[cfg_attr]` or `local_inner_macros`; one inside another macro's tokens (`cfg_if!`); one redefined later; more than 64 definitions, more than 64 KiB, or depth over 8 | A1 and A5. Resolution or behaviour isn't certain. |
| An invocation **before** the definition, **outside its block**, or **qualified** (`crate::m!`) | A2. It resolves through path-based scope. |
| A listed name that the document redefines (`macro_rules! format`) | It is untrusted under the existing rule. This note doesn't open that case. |
| A **poisoned** document, or an included one whose includer is unclean | A1.4. Its scope proves no listed macro, and so no transcriber. |
| An unqualified `select!`, `join!` or `span!` | B2. These are proved only when qualified. |
| A document that rebinds a known crate's name, such as `use super::helpers::{core, …}` importing a helper function called `core` | #1738 poisons it. Proving that the import is a function, not a module, needs cross-document resolution. A per-root narrowing is possible later; it isn't proposed. |
| Ecosystem macros not on the list (`cfg_if!`, `lazy_static!`, `paste!`, `quote!`) | They are unknown. `paste!` really does build identifiers. |
| Real code inside `json!`, `matches!` or user macros that spells the name | This is not a false positive (#1739). |

All of these are conservative `partial`s. None is a new stated limit.

## 6. Expected effect

**Method.** This is an estimate, not a measurement. It was made at `82ffb18f` without a
build, using a token-level model of #1738's scan. The model reads every tracked `.rs`
document: 823 of them, of which the live index selects 813. Inside macro token trees, it marks a
document as "floor" when a string literal sits under a macro invocation that isn't proved,
by #1738's identity and qualification rules.

The model approximates the stored gap regions by "everything inside a macro token tree",
counts each document once, and ignores lone-format-string regions. It finds **26** floor
documents. #1738's own figure was about 29, measured at `ac89885a`.

| Step | Floor documents | Removed | Which |
|---|---|---|---|
| Today | 26 | — | — |
| A: same-document inert macros | 21 | 5 | `store.rs` (`selected_ensure!`, `control_ensure!`), `architecture_core_tests.rs` (`changed!`), `native_evidence/extract.rs` (`measured!`), `tests/index/native_store.rs` (`expired!`), `tests/mcp/output_envelopes.rs` (`per_tool!`) |
| + B: qualified `tokio`/`tracing` entries | 15 | 6 | four `tokio::select!` documents, one `tokio::join!`, one `tracing::enabled!` |
| + C2: `macro_use` precision | 12 | 3 | `references/rust.rs`, `references/rust/digest.rs`, `references/rust/kept.rs` |
| + optional `candle_core::bail!` | 11 | 1 | `search_embed/qwen3.rs` |

No floor document here needed C1. It is included because it is the same reading error,
and it costs nothing.

**What remains (11–12):**

- **9 documents that use `selected_ensure!` from another document**, through
  `use crate::store::selected_ensure;`: `files_read.rs`, `metrics_read.rs`,
  `navigation_read.rs`, `semantic_payload.rs` and five `store/native_first/` modules.
- **`sequence_callback_hops_tests.rs`**, poisoned by a test helper imported under the name
  `core`.
- **`qwen3.rs`**, unless `candle_core` is added.

So, **without a producer**, parts A to C cut the floor by **about 55%**, from 26 to 12 (11 with
candle). That isn't the issue's acceptance: "calls answers for targets that no macro literal
names come back `complete`". On a producer-less checkout shaped like this one, the
cross-document `selected_ensure!` is most of what's left.

**With the producer** (section 2), after #1690 slice 5, standalone call lists here should
lose every floor document whose invocation regions earn C5 credit. That includes the nine
cross-document ones, whatever the macro. The fallback then matters for:

- caller graphs, until Phase 3;
- documents whose producer coverage fails or is stale;
- regions C5 leaves out.

The table above is the producer-less, native-index-only case.

The builder re-measures with the real binary, as #1762 did. The PR reports the result both
producer-less and, once slice 5 has landed, with the producer.

## 7. Tests

Unit tests go in `src/store/unmeasured.rs` (`unmeasured::tests`): scanner masks, the inert
classification and the bounds. Published-fixture tests go in
`src/mcp/projection/completeness_tests.rs`. Each fixture asserts `status`, `gapDocuments` and
the gap's `path`/`line` at the invoking document, for incoming calls and, where relevant,
outgoing calls. Every negative program is one stable rustc accepts.

### 6.1 Positive: these are now `complete`, with the target absent

- **P1. A `selected_ensure!`-shaped local macro.** `($c:expr, $($m:tt)+) => { if !$c { return
  Err(format!($($m)+)); } }`, invoked with a literal message holding an unrelated
  identifier-shaped word. The same fixture with the target **as an argument identifier** stays
  `partial` at the invocation.
- **P2. Transitive.** An inert `outer!` invokes an inert `inner!` defined before it.
- **P3. Self-recursive.** `() => {}; ($s:literal $(, $r:literal)*) => { let _ = $s;
  m!($($r),*); }`.
- **P4. Function-local scope.** The definition is inside a function body and is invoked
  later in the same body (the `expired!` and `changed!` shapes, with a `$x:block` atom).
- **P5. A generated item.** A `per_tool!` shape: a repetition of `#[test] fn $name() {
  helper($lit); }`, with an attribute that holds no metavariable.
- **P6. A re-export is harmless.** `pub(crate) use m;` and `use other::m;` in the same
  document don't stop an in-scope invocation from resolving locally.
- **P7. Qualified B entries.** `tokio::select!`, `::tokio::join!` and `tracing::enabled!`
  with literal arguments.
- **P8. C2.** A document with `self.flags.macro_use` and `let macro_use = …;`, and a listed
  macro with a literal.
- **P9. C1.** `vec![if !(x.contains("lit")) { 1 } else { 2 }]`.
- **P10. Placeholders.** An inert macro forwarding `"{LIMIT}"` to `format!`. **Incoming
  references** to `LIMIT` still report a gap at the `{`, and incoming calls of an unrelated
  name are `complete`.

### 6.2 Negative: these stay `partial`

**Every #1762 regression stays as it is.** If one now relied on a local macro being untrusted
only for its literals, it gets a direct twin. The existing cases are:

- `user_macros_could_hold_a_site_whatever_their_arguments`. Its local `relay! { target }`
  and `relay! { 1 }` become **inert**. They must still give incoming `partial`, from the
  identifier at the invocation and from `target()` in the definition, and outgoing `partial`
  at the caller's line.
- `literals_in_user_or_shadowed_macros_could_hold_a_call`, which covers the `${concat}` and
  shadowed-`format!` cases;
- `a_renamed_list_name_keeps_its_literals`, `a_rebound_crate_name_proves_no_macro`,
  `an_included_file_inherits_its_includers_bindings` and
  `grouped_and_overlong_uses_prove_nothing_they_do_not_show`;
- the include fixtures: the symlinked `..`, the include in a body, the depth chain, lookups,
  summaries and the raw-identifier and named-argument scanner fixtures.

New cases, each with a target that the invocation's literal doesn't spell. The literal names
an included file whose text calls the target:

- **N1. Transitive forwarding into `include!`.** `inner!` is `($s:literal) => { include!($s) }`
  and `outer!` is `($s:literal) => { inner!($s) }`; `outer!("code parts/piece.inc")`. Also a
  three-deep chain.
- **N2. `$x:tt` into `include!`.** `($x:tt) => { include!($x) }`.
- **N3. A wild run into a forwarder.** A `($($t:tt)*) => { relay!($($t)*) }` whose `relay!`
  forwards to `include!`. Once with `relay!` local and not inert, once cross-document.
- **N4. Assembled invocations (T2, T3).**
  - `($a:tt, $c:tt) => { $a ! $c }` with `m!(include, ("piece.inc"))`;
  - `($b:tt, $a:ident, $c:tt) => { $a $b $c }` with `m!(!, include, ("piece.inc"))`;
  - a separator change: matcher `$($t:tt),*`, transcriber `$($t)*`, with
    `m!(include, !, ("piece.inc"))`.
- **N5. Metavariable paths.** `$m!($s)`, `$crate::fwd!($s)` and `$i::json!($s)`.
- **N6. Concatenation and definitions.** A `${concat}` arm, a `concat!`/`env!` arm, and an
  arm that defines `macro_rules!`.
- **N7. Attributes.** `($s:literal) => { #[path = $s] mod x; }` and
  `($m:meta) => { #[$m] extern crate helper; }`.
- **N8. Resolution.**
  - the invocation comes before the definition;
  - the definition is in a sibling function;
  - the invocation is `crate::m!` qualified;
  - the definition carries `#[cfg(any())]` and an imported forwarder of the same name
    exists;
  - a second, later `macro_rules! m` forwards to `include!`;
  - a definition inside `cfg_if! { … }`.
- **N9. The E0659 premise.** A user macro defined in another document expands to a forwarding
  `macro_rules! m` between the local inert `m` and its invocation. The builder first checks
  that stable rustc rejects it. If rustc accepts it, the fallback rule of A2 must keep it
  `partial`, and the test asserts that.
- **N10. Scope inheritance.**
  - an includer with `use helper::json;` includes a file that defines an inert macro calling
    `json!` and invokes it;
  - an includer that defines an inert `m` includes a file that invokes `m!` without
    defining it.
- **N11. Poisoned document.** `use helper as serde_json;` plus an otherwise-inert local macro
  that uses `format!`.
- **N12. B qualification.**
  - `helper::select! { "piece.inc" }`;
  - unqualified `select!` with and without `use tokio::select;`;
  - `mod tokio { pub use helper::relay as select; }` with `tokio::select!`;
  - `use {core::mem, helper::tokio};`.
- **N13. C1 and C2 limits.**
  - `r#if!("piece.inc")` with a raw-named forwarder stays a macro;
  - `#[cfg_attr(all(), macro_use)] extern crate helper;` still poisons;
  - a `macro_use` word inside a user macro's token tree still counts.

### 6.3 Bounds

- **B1.** 65 inert definitions, each invoked with a literal. The answer is `partial`, with one
  gap document caused by the 65th. With 64 definitions it is `complete`.
- **B2.** A chain of nine local macros: `partial`. The same chain at depth 8: `complete`.
- **B3.** Definitions whose text sums past 64 KiB, the last one inert. Its invocation is
  `partial`, and an earlier one's is not.
- **B4.** The bound applies per document, including an `include!` target. An includer with
  64 definitions, including a target with its own 64, is `complete`.

## 8. Contract

The implementation PR adds
`docs/amendments/mcp-readonly-pilot-contract/1788-inert-macro-literals.md`. It amends
[#1738, "What a probe reads in an opaque Rust region"](../amendments/mcp-readonly-pilot-contract/1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region),
with its pointer placed under the "**Any other macro** is a user macro" bullet. The proposed
text, for parts A–C:

> # Amendment (#1788): literal-inert local macros and qualified ecosystem macros
>
> - **Issue:** [#1788](https://github.com/SquashMerge/trellis/issues/1788)
> - **Owner ruling:** the owner's 2026-12-17 direction to fill partial gaps; design note
>   [`docs/design/1788-inert-macro-literals.md`](../../design/1788-inert-macro-literals.md)
> - **Date:** 2026-12-17
> - **Ratification:** proposed, for ratification by the supervisor under the owner's
>   amendment-ratification delegation (2026-11-08)
> - **Amends:** [#1738 opaque Rust regions](1738-probes-skip-literals.md#what-a-probe-reads-in-an-opaque-rust-region)
>
> - **Literal-inert local macros.** A `macro_rules! m` written in the document's own text,
>   outside any macro's tokens, with only lint, `doc` or plain `macro_export` attributes, in a
>   document whose scan is whole and not poisoned, is literal-inert when every arm's
>   transcriber:
>   - invokes only proved list macros other than `include`, `include_str`,
>     `include_bytes`, `concat`, `env` and `option_env`, qualified ecosystem macros, or
>     earlier literal-inert local macros of the same or an enclosing block, at most 8 deep;
>   - puts no `!` after a substitution;
>   - re-emits a `tt` only verbatim (the matcher's own repetition and separator), between
>     group edges, `,` or `;`;
>   - uses no `${…}` or `$$`;
>   - and puts no metavariable in an attribute.
>
>   Every definition of `m` in the document must be literal-inert, and only the first 64
>   definitions and 64 KiB of definition text are read. An unqualified `m!` inside the
>   textual scope of such a definition is literal-inert. That scope is the rest of the
>   definition's enclosing block. Its literals are skipped as a proved list macro's are. Its
>   other tokens are matched by name, and it remains a user macro for calls inside a
>   declaration.
> - **Qualified ecosystem macros.** `tokio::{select, join, try_join, pin}`,
>   `futures::{select, select_biased, join, try_join, pin_mut}`,
>   `tracing::{enabled, span, trace_span, debug_span, info_span, warn_span, error_span}`,
>   `log::{log, log_enabled}` and `anyhow::format_err` are proved only when qualified by
>   exactly their crate. `tokio` and `futures` join the known crates.
> - **Keywords and `macro_use`.** A keyword before `!` is the operator, not a macro. `macro_use`
>   is read as the attribute only inside an attribute's brackets or a macro's tokens.
>
> Any other macro, a macro defined in another document included, stays a user macro.
>
> These rules read only the regions that producer evidence doesn't settle. A `callee` gap
> that earns #1690's positive call-coverage credit (C5) leaves the read's inventory first,
> for the reads that credit applies to.

**Ratification route.**

- **Parts A–C: supervisor.** They stay within the "sound probe" direction the supervisor
  ratified for #1738. They add proofs, trust no name by spelling alone, and change no stated
  limit. The known limit about cross-document shadowing keeps its wording.
  - Its *reach* grows only by the qualified names of B. A glob-imported module named `tokio`
    falls under the same limit as `serde_json` does today.
  - Building A on rustc's E0659 (A2) is a premise, not a new limit. Programs that rustc
    rejects have no sites, and N9 checks the premise.
- **Owner:** anything in section 9.

## 9. Decisions for the owner

1. **D: cross-document macros, now a deferred fallback follow-up.** The producer-first ruling
   changes this. Where rust-analyzer covers a document, #1690's C5 settles a cross-document
   macro's invocation with no resolver (section 2.3). D matters only for:
   - producer-less checkouts;
   - documents the producer doesn't prove;
   - caller graphs before Phase 3.

   Without a producer, the largest remaining cause on this repository after A–C is one
   macro defined in `store.rs` and used in nine other documents. Proving such a use sound
   needs a bounded resolver:
   - **Resolve the import:** `use crate::…::m` (or `self`/`super`) in the module that
     contains the invocation resolves to exactly one captured document's top-level
     `macro_rules! m` plus `pub(crate) use m;`.
   - **Rule out every other binding of the name across the source set:**
     - no other definition of `m`;
     - no `use` that introduces `m` from outside the crate;
     - no glob along the path.

     #1210's textual `macro_rules!` name census may help with this.
   - **Judge the transcriber in the invoking document's identity**, because its macro names
     resolve at the call site.

   That changes "a `macro_rules!` of the same document included" and adds lookups to the
   include-style walk. It needs its own design note. **Recommendation:**
   - build #1690 slices 3–5 first, and A–C after or in parallel (section 2.4);
   - file D as a deferred follow-up, and decide on it after the slice-5 re-measure and
     Phase 3's graph completeness;
   - restate #1788's acceptance in two parts:
     - with the producer, standalone call lists for targets that no macro literal names
       come back `complete` on the documents C5 credits;
     - without it, the floor falls to the cross-document cases.
2. **`candle_core::bail!` on the list** (1 document here). It is a supervisor-level call. I
   lean no: the list should hold widely used crates, and a project-specific entry sets a
   precedent for corpus-tuning.
3. **Unqualified trust for the new names (B2).** Not proposed. It would need module-aware
   import tracking. Revisit only if a measurement shows unqualified `select!` matters.
