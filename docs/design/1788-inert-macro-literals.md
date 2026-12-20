# Design: literal-inert macros for the completeness probe (#1788)

**Status: proposed, for design review before building** (owner rule of 2026-12-19: soundness
work gets a reviewed design note first). Nothing here is built.

Revised after the owner's ruling of 2026-12-19 that Rust completeness is **producer-first**.
Where rust-analyzer positively proves a macro region, that proof settles the region. The
syntactic rules in this note are the **fallback** for regions it doesn't settle.

#1793 withdraws #1684's Rust reference credit, which #1690's C5 needs, so no positive
producer proof exists yet for a Rust call gap. Its replacement is R1-based credit (#1789),
which has to be ratified and built first. **Until then, rules A–C are the operative path for
Rust calls answers, even where the producer runs.** Section 2 says where each applies.

**This revision answers Prime2's review at `e92ea168`.** It closes four fallback holes:

- shadowing through `#[macro_use] mod` (A1.6);
- qualifier stripping by a matcher (T8);
- a forwarded `#[path]` item (A3);
- `async!` in edition 2015 (C1).

It also makes the no-credit rule observable (2.2 and 7.4), keeps future call credit
relation-specific (2.1), states the acceptance test (section 6), and records
`candle_core::bail!` as excluded.

**Prime2's review at `d0918f3e`:** a keyword passed through an `ident` capture, as in
`load!(mod, hidden)`, bypassed C3, C4 and T9. Both rules now scan each invocation's tokens as
well as transcribers, and C4 now covers any `mod` token in any macro region (N22).
`std::thread_local!` is recorded as ratified by the supervisor (2026-12-20), with its nested
checks kept.

**A further revision answers Prime2's review at `af3fdf16`.** It closes two more holes, and
both also exist in #1738's shipped rules:

- **Macro-generated bindings** (C3). A macro can emit `mod tokio { pub(crate) use crate::select; }`
  or `mod $alias { … }` and so change what a trusted qualifier means. A document where any
  macro could generate a binding now proves nothing.
- **Out-of-line modules** emitted or forwarded by a macro (C4, T9). The region they sit in now
  holds any name.

Section 6 gives the re-checked estimate.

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

By owner ruling (2026-12-19), Rust completeness is producer-first. A macro region is settled
by rust-analyzer's own expansion wherever the producer covers the document at the pin **with
a positive proof**. Where it does, the syntactic rules in sections 4–8 never see the region.
Today, though, no positive proof for a Rust call gap is available or ratified (2.1).

**So, until a ratified replacement is built, this note's rules A–C are the operative path for
Rust calls answers, even where the producer runs.**

### 2.1 Why #1690's C5 can't settle a Rust call gap yet

[#1690's C5, "call coverage needs a positive proof"](1690-producer-callness-and-reference-paging.md#c5-call-coverage-needs-a-positive-proof)
credits a `callee` gap G only when all eight of its clauses hold:

1. a complete extension;
2. one trigger with a range equal to G's;
3. a complete expansion;
4. `uses` equal to `descended`;
5. no unresolved locals or skipped generated records;
6. no unrepresented calls;
7. no blocking skip;
8. phase 1's reference credit for the same region, which is #1684's region settlement.

**Clause 8 fails for Rust.** Prime showed that #1684's phase-1 Rust reference credit is
unsound. Two regions with complete, all-zero #1690 trigger accounting still hold a
reference the producer never emits:

- an unresolved `keep!(Present)`;
- a compiler-checked `format_args!("{Present}")` with an imported `const`.

[#1793](https://github.com/SquashMerge/trellis/issues/1793) withdraws that credit for Rust
and keeps the admitted rows. With clause 8 unsatisfiable, **#1690's C5 grants no Rust call
credit.** Slices 3–5 still deliver the transport, the producer call rows (C1, slice 4) and the
generated-use rows (C3, slice 5). Those rows are evidence, not settlement.

C5's counts are a negative check: zero unresolved and zero unrepresented don't prove that
every use was emitted. A Rust call gap needs a **positive inventory** of the uses in the
region.

**The replacement: R1.** The #1789 design (PR #1791,
`docs/design/1789-target-scoped-reference-completeness.md`, section 0) specifies R1, a
complete in-region use accounting. For a trigger T and every trigger nested in or delegated
from its expansion, the driver enumerates every eligible use:

- every source use in T's range, format-string internals and `matches!` paths included;
- every `source`, `definitionBody` and `generated` expansion use.

It records exactly one disposition for each: `represented` (naming its claim), `excluded`
(with a proof) or `blocked` (with a reason). Credit needs `eligibleUses = represented +
excluded` and `blocked = 0`, and Trellis checks that every represented use routes to an
admitted row. R1 ships as a new driver protocol and reader, with its own release and
qualification.

**Producer settlement of a Rust call gap, once ratified and built.** I expect it to be C5's
clauses 1–7, with R1's accounting in place of clause 8. The exact text belongs to #1690's
and #1789's amendments, and the owner or supervisor ratifies it. This note doesn't define
it. Whatever its text, it must stay **relation-specific** (Prime2):

- **Each call must reach the call relation.** For every use R1 accounts for that could be a
  call relevant to the scoped read, the amendment must prove one of two things:
  - an admitted producer **call** row (C1, or a C3 generated use with call proof) reaches
    the scoped call relation;
  - or an equivalent native call row does.
- **Reference evidence doesn't count.** A reference-only row, or an exclusion proved for
  the reference relation, does not settle a possible call.
- **Outgoing needs an owner.** Outgoing credit also needs a **proved owner** wherever the
  call could belong to the requested declaration. A row with no proved owner (C3's "no
  exact join") can't settle an outgoing gap.
- **The two inventories stay apart.** Call credit settles only the `callee` inventory, and
  reference credit only the `reference` inventory (2.2).

**Where that credit will apply.** Per C5's "What credit does" and the owner's answer (7) on
#1690, it covers explicitly scoped reads: the standalone call lists and Explore's calls
sections. Call graphs take it only with Phase 3's "completeness per hop". That is my reading
of #1690, and the supervisor should confirm it.

### 2.2 Where the fallback applies

Rules A–C apply, per region, to every `callee` gap that has no ratified producer credit for
that read. **Until R1-based credit is built, that is every Rust `callee` gap.** After that,
the fallback covers:

- **No producer:** none is configured, or the producer isn't qualified for the target.
- **Coverage not current:** it is stale, pending or missing at the pin; the extension is
  capped, `bare` or absent; or the document has no R1 record, or an older one.
- **No proof for the region:**
  - an inactive `cfg` or feature;
  - a proc macro with no server, or a build script that failed;
  - `unobservable` derives, or depth and cap limits;
  - any `blocked` use;
  - unrepresented calls;
  - a would-be generated-member target before #1690's slice 6.
- **Gaps with no equal trigger:** a `macro_rules!` body gap, and the sub-trigger gaps of
  Decision 0019, whose R2 credit is deferred. A local macro's body is therefore always
  probed by the fallback, so a name the body spells still counts.
- **Reads the credit doesn't cover:** call graphs, until Phase 3.

The two compose per region. Credited gaps leave the answer's inventory, and the #1738 probe
with rules A–C runs over the rest. Credit only removes regions, so the composition is sound
when each part is.

**No credit, observably.** Until R1-based call credit is ratified and built, nothing removes
a Rust `callee` gap from a calls answer.

- **No reference seal counts for calls.** That includes a seal published today, one stored
  in the index, and one inherited through delta reuse.
- **#1793 handles the read side for references.** Its reads ignore stored and inherited
  Rust reference seals, so they don't suppress reference gaps either.
- **The inventories stay separate.** A credit, a seal, a producer row or a fallback-probe
  result for the `reference` inventory never clears a `callee` gap, and the reverse holds
  too.
- **The admitted rows stay visible.** Producer rows admitted under #1684, and after slices
  4–5 under C1 and C3, still appear in answers. They are evidence, not settlement.

Section 7.4 has the control fixture that pins this.

**References benefit too.** The #1789 fallback probe for references reuses this note's
literal classification unchanged (its section 3). Building A–C therefore narrows references
answers as well as calls answers.

### 2.3 The cross-document `selected_ensure!` question

- **Until R1-based call credit lands,** the producer settles nothing for Rust calls. The nine
  documents that use `selected_ensure!` from another document stay in the floor on this
  repository too. Section 6's table is today's expected result here, with or without the
  producer.
- **Once R1-based credit lands,** standalone call lists on documents with current, complete
  R1 accounting should lose those nine. Their invocations are fn-like `macro_rules!`
  triggers that expand completely. Call graphs and producer-less checkouts keep them.
- **The cross-document resolver** (section 9, D) is still sound to build. Its value now
  depends on how far off R1 is:
  - it covers this repository's largest remaining cause until R1 lands;
  - after that, it covers producer-less checkouts, documents without R1 proof, and call
    graphs before Phase 3.

  It needs its own design. I recommend deciding on it once R1 has a schedule (section 9).

### 2.4 Build order

This follows the order decided on 2026-12-19 in #1789's note, with #1788 moved earlier.

1. **#1731** qualifies for its ratified slice-2 scope.
2. **#1793** withdraws Rust reference-gap credit, and keeps the rows.
3. **#1788 A–C now, in parallel with steps 2 and 4.** They are the operative path for Rust
   calls answers until R1-based credit exists. #1789's fallback probe also reuses them.
   - They need no producer data, and depend on neither #1793 nor R1.
   - They touch only the scanner and identity code in `src/store/unmeasured.rs`, plus
     fixtures.
4. **#1690 slices 3–5** proceed as designed for transport, producer calls and generated
   uses, with no Rust C5 credit.
5. **R1** lands as a versioned driver and reader, with its own release and qualification
   (#1789, section 0).
6. **R1-based Rust call-gap credit,** once its amendment is ratified. It removes credited
   regions before the fallback runs.

**Re-measures.** #1788's PR reports the producer-less figure, which is also today's figure
with the producer. A second re-measure follows step 6.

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
  - the identity scan: rebinding, grouped `use` trees, the 4 KiB window, inherited scope.
    C2 narrows its reading of `macro_use`, and C3 and C4 tighten it;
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

All three are the producer-first **fallback** (section 2). They read only regions without
ratified producer credit, which today means every Rust `callee` gap.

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
   "Identity"), and it is not binding-open (C3). A poisoned document has no inert macros. Inertness depends on the transcriber's
   listed macros being proved, and a poisoned scope proves none.
5. `m` is not a listed name (`format`, `json`, `include`, …), and the document has no
   `macro m` item (`decl_macro`). A listed name that the document redefines stays untrusted
   under the existing rule. This note doesn't open that case.
6. **The document has no `#[macro_use]` at all.** That means any `macro_use` that C2 reads
   as a possible attribute, including one inside `cfg_attr` or inside a macro's tokens.
   - A `#[macro_use] mod other;` brings `other.rs`'s `macro_rules!` definitions into textual
     scope from that point on. They come from a file module, so they are **not**
     macro-expanded, and E0659 doesn't stop them from shadowing a local definition (Prime2's
     hole 1).
   - An inline `#[macro_use] mod` does the same past its closing brace.
   - `#[macro_use] extern crate` feeds a prelude that textual scope outranks. It is excluded
     anyway, to keep the rule simple.

   None of the five documents A clears on this repository has a `#[macro_use]`.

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
    invocation in another.

  All of these resolve through path-based scope, which this reader doesn't follow.
- **Cross-document:** an invocation that relies on a definition in another document stays
  untrusted. That covers a parent file's definition before `mod this;`,
  `use crate::store::selected_ensure;` and `#[macro_export]` paths. A `#[macro_use] mod`
  turns off A for the whole document (A1.6). See section 9, D.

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

A definition is **inert** when every arm meets all of T1 to T8. T1–T7 constrain the
transcriber, and T8 the matcher. In these rules,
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
  - a keyword in C1's edition-independent set, such as `if`, `while`, `return`, `match`,
    `in`, `let` or `else`, where it is the prefix operator;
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
- **T6. Attributes take no metavariables, and no `path`.** No metavariable appears inside a
  `#[…]` or `#![…]` in the transcriber. No attribute there contains the identifier `path`,
  fixed or not, including inside `cfg_attr`.
  - **Ruled out:** `#[path = $s] mod x;`, `#[path = "x.inc"] mod x;`, `#[doc = $s]`, `#[$m]`
    and `#[cfg_attr($c, …)]`.
  - **Allowed:** an attribute without metavariables or `path`, such as
    `#[tokio::test(flavor = "multi_thread")]` or `#[cfg(feature = "x")]`. A proc-macro
    attribute or derive in the transcriber sees the generated item exactly as if it had been
    written there. That is the existing stated `procMacros` limit, unchanged.
- **T7. It is read whole.** An unbalanced delimiter, an arm with no `=>`, a fragment kind not
  listed above, or a token the parser doesn't know makes the definition not inert.
- **T8. The matcher strips no qualifier** (Prime2's hole 2). The scan judges each caller
  invocation by its whole written path, `tokio::select!` included. Suppose a matcher
  consumes the tokens just before a capture, as `(tokio :: $($t:tt)*)` does. Then the
  transcriber can re-emit `select ! ("x")` unqualified, and that resolves to whatever
  `select` means at the call site, such as a local forwarder to `include!`.
  - **Which captures:** every capture that can hold a macro invocation: `tt` (alone or as a
    repetition), `expr`, `expr_2021`, `stmt`, `block`, `item`, `pat`, `pat_param`, `ty` and
    `meta`.
  - **The rule:** in the matcher, each such capture must come right after a group start,
    `,`, `;`, `=` or `=>`, never after an identifier, `::`, `$crate`, another capture or
    any other token.
  - **Separators:** a repetition of such a capture has a `,` or `;` separator, or none.

  A caller token after one of those can't be part of a path, so the capture starts with
  the invocation's full path.

  The transcriber side needs no new rule. A wild run is isolated by T3. An atom is
  substituted as an opaque nonterminal, which can't take a qualifier.
- **T9. It emits no binding and loads no module** (Prime2, `af3fdf16`). The transcriber has
  no `mod`, `use`, `extern`, `macro` or `macro_rules` token. C3(a) and C4 also scan each
  invocation's tokens, which is where a keyword passed through a capture is written.
  - That rules out `mod $alias { pub(crate) use crate::stringify; }`, which could rebind a
    qualifier the scan trusts.
  - It also rules out an out-of-line `mod hidden;`, which loads a file by ordinary module
    lookup. That file could be a symlink that #1601 never captures.

  C3 and C4 go further, for the whole document.

The rules look only at the token shapes of the matcher and transcriber and at the matcher's
kinds. They need no macro-by-example engine.

**One rule at the invocation, for forwarded items** (Prime2's hole 3). An `item`, `stmt` or
`tt` capture can carry the caller's own `#[path = "code.inc"] mod x;` into the expansion.
That loads a file whose calls this reader never measured, and A would then skip its
literal. So an invocation whose token tree contains an attribute holding the identifier
`path`, directly or inside `cfg_attr`, is **untrusted**, even when its macro is inert. A
`path` attribute written outside any macro is still #1703's concern, as before.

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
  and the document has no `#[macro_use]` to bring another document's definitions into that
  scope (A1.6). So `I` expands with one of `m`'s local definitions (A2), and all of them are
  inert.
- **No new invocations.** Each token of the expansion comes either from the transcriber or
  from a fragment of `I`. An invocation in the expansion is one of three kinds:
  - written whole in the transcriber, which T1 proves;
  - whole inside one fragment, meaning an atom or an isolated verbatim wild run (T3). Then it
    was contiguous in `I`, with its full written path, since T8 strips no qualifier. The
    scan judged it at the call site by that path and its own identity. An untrusted inner
    macro keeps its literals as code.
  - spread across a fragment boundary. That needs a `!` next to a substituted token, which T2
    and T3 forbid.

  By induction on expansion steps (A4), no step reaches `include!`, a proc macro,
  `concat_idents!` or an unproved macro.
- **No new bindings.** A qualified or listed name keeps the identity the scan proved. A
  binding written in the text is read by #1738's identity scan. A generated one would need
  one of these:
  - a transcriber in this document with a binding token, which T9 and C3 rule out;
  - an untrusted macro or `include!` in item or statement position, or one inside an inert
    macro's tokens, which C3 rules out;
  - a proc macro, which is the stated `procMacros` limit.
- **No new identifiers or loaded files.** Rust builds an identifier from a literal only
  with `${concat}` (T5 and the document guard), with `concat_idents!` (T1), or in a proc
  macro (T1; T6 for attributes, otherwise the `procMacros` limit).
  - A literal becomes a file to load only through `include!` (T1) or a `path` attribute.
    The transcriber can't write one (T6), and an invocation that carries one is untrusted.
  - A module file is loaded only by a `mod` item. T9 bars one from the transcriber, and C4
    counts any out-of-line `mod` in the region.
  - So each literal of `I` stays a literal.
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
| `std` (unqualified, as the other std entries) | `thread_local` | **Ratified by the supervisor, 2026-12-20.** In the pinned std implementation, its caller-visible bindings are value-namespace `const` keys, so it is binding-safe for C3. It forwards attributes, types and initializer expressions, so its tokens still get every nested check: nested macros by their own identity, `include!`, C4's `mod` rule and the `#[path]` rule. It is needed so that C3 doesn't regress about 27 documents here (section 6). |

Two entries are not proposed:

- **`thiserror`, `serde`, `clap`:** these are derives with helper attributes
  (`#[error("…")]`, `#[serde(rename = "…")]`). Literals in attributes are already skipped
  under the stated `procMacros` limit, so they need no entry.
- **`candle_core::bail!`: excluded by supervisor ruling.** It is
  `Err(Error::Msg(format!(…)))`, but it is used by one document here, and a project-specific
  entry would tune the general list to one corpus.

### C. Fixes to the existing scan

C1 and C2 make the scan more exact, and neither trusts anything new. C3 and C4 close holes
in #1738's shipped rules that Prime2 found while reviewing this note. They apply whether or
not A and B land.

- **C1. A keyword before `!` is the operator.** A single-segment path that is a keyword
  **in every edition**, followed by `!`, is the prefix `!` operator, not a macro name. Rust
  doesn't allow a keyword as a macro name unless it is raw. Today `if !(a || b.contains("x"))`
  inside a token tree reads as an untrusted `if!` macro, and its literal is kept as code.
  - **The set:** the 2015 strict and reserved keywords: `as`, `break`, `const`, `continue`,
    `crate`, `else`, `enum`, `extern`, `false`, `fn`, `for`, `if`, `impl`, `in`, `let`,
    `loop`, `match`, `mod`, `move`, `mut`, `pub`, `ref`, `return`, `self`, `Self`, `static`,
    `struct`, `super`, `trait`, `true`, `type`, `unsafe`, `use`, `where`, `while`,
    `abstract`, `become`, `box`, `do`, `final`, `macro`, `override`, `priv`, `typeof`,
    `unsized`, `virtual` and `yield`.
  - **Not in the set:** `async`, `await`, `dyn`, `try` and `gen`. Edition 2015 lets
    `async!` be a user macro (Prime2's hole 4), and the reader doesn't track editions, so
    these stay macro names.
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
- **C3. A document where a macro could generate a binding proves nothing.** #1738's identity
  scan reads the bindings written in the text: `mod`, `use`, `extern crate` and renames. A
  macro expansion can also bind a name in the enclosing module or block. A generated
  `mod tokio { pub(crate) use crate::select; }` makes `tokio::select!` a user forwarder, and
  a generated `use crate::fwd as json;` does the same to `json!`. So a document is
  **binding-open**, and is read as poisoned, with no listed, part-B or `include!` macro
  proved and no inert macro, when either of these holds:
  - **(a) A binding keyword is written where a macro could emit it.** A `mod`, `use`,
    `extern`, `macro` or `macro_rules` token (not a raw identifier) appears in either of
    these places, whatever follows it:
    - any `macro_rules!` transcriber in the document;
    - the token tree of any invocation of a macro other than a proved list macro or a
      qualified part-B macro. **Inert local macros are included.**

    That covers `mod $name { … }`. It also covers Prime2's `load!(mod, tokio)` with
    `($keyword:ident, $name:ident) => { $keyword $name; }`, where the keyword reaches the
    transcriber through an `ident` capture.

    Why this is enough: on stable Rust a `macro_rules!` expansion can't synthesize a
    keyword. Every keyword token in an expansion was written in some source text. For a
    binding to reach this document's scope, the expansion must come from one of these:
    - a macro whose tokens come only from this document's transcribers and invocations.
      That is a local macro, and (a) scans both. Captures pass through nested forwarding
      unchanged, so the keyword is in the outermost invocation's tokens.
    - an unseen macro in item or statement position, which (b) catches;
    - an `include!` in item position, which (b) also catches;
    - a proc macro, which is the stated limit.

    `${concat}` and `concat_idents!` are unstable, and they build identifiers. A document
    that uses either is binding-open too, under the same rule as #1738's document guard.
  - **(b) An unseen expansion could bind.** The document invokes a macro in an unsafe
    position, and the macro isn't one of these:
    - a proved list macro, unless it is `include!`;
    - a qualified part-B macro;
    - an inert local macro;
    - `macro_rules!` itself.

    An unsafe position is one of two:
    - **item or statement position:** the token before the macro path is `;`, `{`, `}`,
      the `]` that closes an attribute, or the document start;
    - **anywhere inside an inert local macro's tokens,** since its transcriber may place
      the tokens in item position.

    That covers a cross-document user macro, `cfg_if!`, `lazy_static!`, a local macro that
    isn't inert, and `include!` in item position, whose text binds in the includer's scope.
    An invocation in expression position, inside a list or part-B macro, can bind only
    within its own expansion. Its tokens are already inside an untrusted group, so its
    literals are already code.

  A binding a proc macro generates, from an attribute or a derive, stays the stated
  `procMacros` limit, as in #1738. The check reads the whole text with comments and literals
  blank. It is linear in the document, and it runs during the same read as the identity
  scan.
- **C4. A `mod` token inside a macro region could load a file.** An out-of-line module loads
  its file by ordinary lookup, or by `#[path]`. That file can be a symlink outside the
  checkout, which #1601 doesn't capture. A macro can also assemble `mod hidden;` from
  captures, as Prime2's `load!(mod, hidden)` does.
  - **So any `mod` token, not a raw identifier, counts wherever a macro could emit it:**
    - inside the token tree of **any** macro invocation, list and part-B macros included.
      A `thread_local!` initializer block can hold `#[path = "hidden.inc"] mod hidden;`.
    - inside a `macro_rules!` transcriber.
  - **Each such region holds any name,** for name and reference probes, even with no
    literal. It works like a string kept as code, with its witness at the `mod`. The
    regions are:
    - the invocation whose tokens hold the `mod`;
    - for a transcriber, the definition, and **every invocation** of that macro name in the
      document, so the gap is reported at the invocation.
  - **Inline-looking text is no proof.** `mod x { … }` written in a macro's tokens doesn't
    prove the module is inline: a matcher can capture `mod`, `x` and the block separately,
    then emit `mod x;`.
  - **The literal-free case is covered.** `macro_rules! load { () => { mod hidden; } }`
    with `load!();` is a hole in #1738 today, because it has no literal and nothing flags
    it. Now both the definition and each `load!();` count.
  - **Outgoing calls don't need the rule.** Inside a block, rustc rejects an out-of-line
    module **without `#[path]`**, and accepts one with it. Either way, the module's calls
    belong to its own functions, not to the enclosing declaration.
  - **Accounting is a later refinement.** Settling the gap would mean proving that the
    loaded module file is a captured, read document. That needs rustc's module-path rules
    at the invocation site, and this note doesn't propose it.
  - **A macro defined in another document** still counts only where its definition is in
    the answer's scope. That is #1738's existing rule for calls a macro body writes, and
    it is unchanged here (section 9).

## 5. What stays partial, and why

| Case | Why it stays partial |
|---|---|
| A macro defined in **another document**, such as `use crate::store::selected_ensure;`, `#[macro_use] mod macros;`, a parent file's definition or `$crate::m!` | Path-based resolution across documents, re-exports and globs isn't followed. The using document can't see the transcriber. Section 9, D. |
| A local macro that **forwards a literal to `include!`**, `include_str!`, `include_bytes!`, `concat!` or `env!`, directly or through a local macro | T1. Transitive forwarding is covered, at any depth up to 8. |
| A local macro that passes a **`$x:tt` or `$x:literal` into any of those**, or into a cross-document or unknown macro | T1. |
| **tt-munchers**, reordering macros, separator-changing repetitions and `$a $b $c` glue | T3. They can assemble an invocation the caller never wrote. |
| `$m!(…)`, `$crate::m!(…)`, `$i::json!(…)`, `${concat(…)}`, `${count}`, `concat_idents!`, nested `macro_rules!` | T1, T2, T5. |
| Metavariables inside attributes (`#[path = $s]`, `#[$m]`), or any `path` attribute in a transcriber | T6. |
| A matcher that consumes tokens before an invocation-capable capture, such as `(tokio :: $($t:tt)*)` | T8. It could strip a qualifier the scan relied on. |
| An invocation carrying a `#[path]` attribute (`m! { #[path = "code.inc"] mod x; }`) | It is untrusted at the invocation (A3). |
| Any document with a `#[macro_use]` | A1.6. Another document's definitions could shadow the local one. |
| `async!`, `await!`, `dyn!`, `try!`, `gen!` | C1 leaves them as macro names, since they are identifiers in some editions. |
| A definition with `#[cfg]`, `#[cfg_attr]` or `local_inner_macros`; one inside another macro's tokens (`cfg_if!`); one redefined later; more than 64 definitions, more than 64 KiB, or depth over 8 | A1 and A5. Resolution or behaviour isn't certain. |
| An invocation **before** the definition, **outside its block**, or **qualified** (`crate::m!`) | A2. It resolves through path-based scope. |
| A listed name that the document redefines (`macro_rules! format`) | It is untrusted under the existing rule. This note doesn't open that case. |
| A **poisoned** document, or an included one whose includer is unclean | A1.4. Its scope proves no listed macro, and so no transcriber. |
| A **binding-open** document: `mod`, `use`, `extern`, `macro` or `macro_rules` in a transcriber or in the tokens of a non-list macro invocation (inert ones included), or an untrusted macro or `include!` in item or statement position | C3. A generated binding could change a trusted qualifier or name. |
| Any `mod` token in a macro body or in any macro invocation's tokens, `load!(mod, hidden)` included | C4. It could load a file the reader never captured. |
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
| + C3/C4 soundness fixes, with `std::thread_local!` listed (B3) | 18 | +6 added | See the list below the table. |
| ~~`candle_core::bail!`~~ | — | — | Excluded by supervisor ruling. `search_embed/qwen3.rs` stays. |

**`thread_local!` is load-bearing.** Without it on the list, C3 makes every document with an
item-level `thread_local!` binding-open. That is about 27 more documents here, `store.rs`
among them, and the floor would rise to about **45**, above today's 26. Hence the B3 entry.

**The six documents C3 and C4 add:**

- **`tests/semantic/proptest_native_first.rs`** (C3(b)). Its local `reduced_limit_bands!`
  calls `concat!`, so it isn't inert, and it is invoked at item level.
- **`tests/fixtures/scip-rust-analyzer-shared-keys/workspace/src/lib.rs`** (C4), for
  `items! { mod inner; }`.
- **Four documents with an item-level `include!`** (C3(b)):
  - `build.rs`;
  - `src/extractor_inputs_tests.rs`;
  - `src/semantic_join_inputs_tests.rs`;
  - `tests/fixtures/resident-ra/build-inputs/gen/src/lib.rs`, which #1738 already counts
    for its computed include path, though the model leaves it out of today's 26.

  The previous revision's figure of 14 left these four out. That was a mistake in the
  model, not a change in the rules.

Scanning each invocation's tokens for binding keywords, new in this revision, adds no
document here.

**A refinement, not proposed:** read an included target's written bindings into the
includer's identity, under #1738's rules, instead of making every item-level `include!`
binding-open. It would recover at most `build.rs` here, since the two tests include through
`..`, and each target has a `use` line that would need judging. Its cost is a two-phase
include walk, so it is left out.

No floor document here needed C1. It is included because it is the same reading error,
and it costs nothing.

**A's five documents still qualify, re-checked after A1.6, T8, T9 and C3:**

- none has a `#[macro_use]`;
- every matcher puts its captures after a group start or `,`;
- no transcriber has a `mod`, `use`, `extern` or `macro` token;
- their only item-level macro outside A and the list is `thread_local!`, in `store.rs`.

The nine cross-document documents were already in the floor. C3 also makes them
binding-open, because `selected_ensure!` is an unseen macro in statement position. That
adds nothing to the count.

**What remains (18):**

- **9 documents that use `selected_ensure!` from another document**, through
  `use crate::store::selected_ensure;`: `files_read.rs`, `metrics_read.rs`,
  `navigation_read.rs`, `semantic_payload.rs` and five `store/native_first/` modules.
- **`sequence_callback_hops_tests.rs`**, poisoned by a test helper imported under the name
  `core`.
- **`qwen3.rs`**, for its `candle_core::bail!`.
- **The six C3/C4 documents** above. Each is a correct gap under the tightened rules.

So, **without a producer**, parts A to C cut the floor by **about 30%**, from 26 to 18. That
is an **estimate**, and its 18 still include the nine cross-document documents. It isn't the
issue's acceptance: "calls answers for targets that no macro literal
names come back `complete`". On a producer-less checkout shaped like this one, the
cross-document `selected_ensure!` is most of what's left.

**With the producer:** until R1-based call credit is ratified and built (section 2), the
producer settles no Rust call gap. So the table above is also the expected result on this
repository with rust-analyzer running.

Once that credit lands, standalone call lists here should also lose every floor document
whose invocation regions it credits. That includes the nine cross-document ones, whatever
the macro. The fallback then still matters for:

- caller graphs, until Phase 3;
- documents without current R1 accounting;
- gaps with no equal trigger.

The builder re-measures with the real binary, as #1762 did, and reports the result in the
PR. A second re-measure follows R1-based credit.

When that later credit is tested for acceptance, the test asserts two things **separately**:

- **Credited gaps are removed:** the exact gaps the credit names leave the answer's
  `callee` inventory;
- **whole-answer `complete`:** which still depends on every other region and term.

Then a fallback region that is still partial can't hide a credit that failed to apply, and
the reverse can't happen either.

## 7. Tests

Unit tests go in `src/store/unmeasured.rs` (`unmeasured::tests`): scanner masks, the inert
classification and the bounds. Published-fixture tests go in
`src/mcp/projection/completeness_tests.rs`. Each fixture asserts `status`, `gapDocuments` and
the gap's `path`/`line` at the invoking document, for incoming calls and, where relevant,
outgoing calls. Every negative program is one stable rustc accepts.

### 7.1 Positive: these are now `complete`, with the target absent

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

### 7.2 Negative: these stay `partial`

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

Prime2's four holes. Each is a program stable Rust accepts. Each keeps the **invoking**
document `partial` with no producer credit, and each asserts the gap line at the invocation:

- **N14. Shadowing through `#[macro_use] mod`.** `lib.rs` holds, in order:
  - an inert `macro_rules! m { ($s:literal) => { let _ = $s; } }`;
  - `#[macro_use] mod fwd;`, where `fwd.rs` defines
    `macro_rules! m { ($s:literal) => { include!($s) } }`;
  - `fn caller() { m!("piece.inc") }`.

  `piece.inc` calls `target()`. A second variant puts `fwd`'s definition in an inline
  `#[macro_use] mod fwd { … }` before the invocation.
- **N15. Qualifier stripping.** `lib.rs` defines
  `macro_rules! strip { (tokio :: $($t:tt)*) => { $($t)* } }` and a forwarding
  `macro_rules! select { ($s:literal) => { include!($s) } }`, then calls
  `strip!(tokio::select!("piece.inc"))`. Variants:
  - an `expr` capture, `(tokio :: $e:expr) => { $e }`;
  - a capture after another capture, `($q:ident $c:tt $($t:tt)*) => { $($t)* }`.
- **N16. A forwarded `#[path]` item.**
  `macro_rules! items { ($($i:item)*) => { $($i)* } }` with
  `items! { #[path = "code.inc"] mod hidden; }`. `code.inc` isn't captured as a Rust document
  and calls `target()`. A variant uses `#[cfg_attr(all(), path = "code.inc")]`.
- **N17. `async!` in edition 2015.** A fixture crate with `edition = "2015"` defines
  `macro_rules! async { ($s:literal) => { include!($s) } }` and calls
  `async!("piece.inc")`. Controls: the same with `try!` and `dyn!`.

Prime2's two cases at `af3fdf16`, plus #1738 variants of them. Each is accepted by stable
Rust. Each asserts `partial` with the gap at the **invoking** document's line, for incoming
calls and, where relevant, outgoing calls:

- **N18. A generated binding for a part-B qualifier.**
  - `fwd.rs` has `#[macro_export] macro_rules! select { ($p:literal) => { include!($p) }; }`.
  - `lib.rs` defines `macro_rules! shadow { ($name:ident) => { mod $name { pub(crate) use crate::select; } }; }`
    and invokes `shadow!(tokio);` at item level.
  - In a **separate** function, it calls `tokio::select!("piece.inc")`.

  Variants:
  - `shadow!` defined in another document and imported;
  - `shadow!(tokio);` as a statement inside the calling function's block;
  - `shadow!(tokio)` forwarded through an inert local `($($t:tt)*) => { $($t)* }`;
  - the existing list: `shadow!(serde_json)` and `serde_json::json!("piece.inc")`.
- **N19. A generated binding inside an inert-looking transcriber.**
  `macro_rules! wrap { ($alias:ident, $file:literal) => { mod $alias { pub(crate) use crate::stringify; } std::stringify!($file) }; }`
  invoked as `wrap!(std, "piece.inc")`, with an exported forwarding `stringify!`.
- **N20. An out-of-line module from a macro.** `hidden.rs` is a symlink to a file outside
  the checkout that calls `target()`.
  - **Prime2's case:** `macro_rules! load { ("piece") => { mod hidden; } }` with
    `load!("piece");`.
  - **Literal-free:** `() => { mod hidden; }` with `load!();`, which is partial today only
    through C4.
  - **Forwarded:** `items! { mod hidden; }` through an inert
    `($($i:item)*) => { $($i)* }`.
  - **Metavariable name:** `($n:ident) => { mod $n; }` with `load!(hidden);`.
- **N21. `include!` in item position.** `lib.rs` has `include!("defs.rs");` at module level.
  `defs.rs` holds `mod serde_json { pub use crate::relay as json; }`. `lib.rs` also calls
  `serde_json::json!("piece.inc")`. This is a #1738 hole that C3 closes. The includer's
  identity has to account for the bindings its included text writes.

- **N22. Keywords through captures** (Prime2 at `d0918f3e`). Both use
  `macro_rules! load { ($keyword:ident, $name:ident) => { $keyword $name; }; }`, a macro
  that passes A3.
  - `load!(mod, hidden);` with `hidden.rs` a symlink outside the checkout that calls
    `target()`. There is no literal, and it must still be an all-name gap at the
    invocation (C4).
  - `load!(mod, tokio);` with `tokio.rs` re-exporting a forwarding `select!`, and then
    `tokio::select!("piece.inc")` (C3).

  Variants:
  - the keyword forwarded through a second local macro, `outer!(mod, tokio)` calling
    `load!($k, $n)`;
  - a `$k:tt` capture instead of `ident`;
  - `thread_local! { static X: u8 = { #[path = "hidden.inc"] mod hidden; hidden::v() }; }`,
    which is binding-safe but still a C4 gap.

**Controls** (these stay `complete`):

- an untrusted user macro in **expression** position, as in `let _ = other!(x);`, with a
  qualified list macro elsewhere;
- a `thread_local!` at item level, if the owner accepts it on the list (section 9).

### 7.3 Bounds

- **B1.** 65 inert definitions, each invoked with a literal. The answer is `partial`, with one
  gap document caused by the 65th. With 64 definitions it is `complete`.
- **B2.** A chain of nine local macros: `partial`. The same chain at depth 8: `complete`.
- **B3.** Definitions whose text sums past 64 KiB, the last one inert. Its invocation is
  `partial`, and an earlier one's is not.
- **B4.** The bound applies per document, including an `include!` target. An includer with
  64 definitions, including a target with its own 64, is `complete`.

### 7.4 The no-credit control

Admitted producer rows stay visible, and the Rust `callee` gap still goes through the
fallback. This is a published fixture with a rust-analyzer batch. The phase-1 builder admits
#1684 reference rows in it, and once slices 4–5 land, C1 and C3 call rows as well. Its
document holds two things:

- a reference row inside a user-macro invocation `relay!(Present, "piece.inc")`;
- the same document's `callee` gap.

**What it asserts:**

1. **The rows are returned.** The admitted producer rows appear in the references answer,
   and in the call lists once slice 4 lands.
2. **The calls answer is unchanged by them.** It stays `partial`, with the gap at the
   invocation line. That holds:
   - with the phase-1 seal present;
   - with a seal stored in the index;
   - with a seal inherited through a delta reuse;
   - after #1793.
3. **The fallback decides.** The same fixture with an inert local `relay!` and a target
   absent from it comes back `complete` for calls. The references answer's
   `referenceCoverage` is still decided by #1793's rules alone: no call-side result clears
   a reference gap, and no reference-side result clears a call gap.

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
>   - and puts no metavariable, and no `path`, in an attribute.
>
>   Its matcher puts every capture that can hold an invocation right after a group start,
>   `,`, `;`, `=` or `=>`. The document has no `#[macro_use]`. An invocation whose tokens
>   carry a `path` attribute is a user macro.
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
>   exactly their crate. `tokio` and `futures` join the known crates. `thread_local` joins
>   the std entries, under their existing rule.
> - **Keywords and `macro_use`.** A keyword of every edition (2015's strict and reserved
>   keywords; not `async`, `await`, `dyn`, `try` or `gen`) before `!` is the operator, not a
>   macro. `macro_use` is read as the attribute only inside an attribute's brackets or a
>   macro's tokens.
> - **Generated bindings.** A document proves no listed, ecosystem, `include!` or local
>   macro when either of these holds:
>   - a `mod`, `use`, `extern`, `macro` or `macro_rules` token appears in a `macro_rules!`
>     transcriber, or in the tokens of an invocation of any macro other than a proved list
>     macro or a qualified ecosystem macro;
>   - it invokes some other macro in item or statement position, or inside a literal-inert
>     macro's tokens. Other here means any macro except a proved list macro (but not
>     `include!`), a qualified ecosystem macro, a literal-inert local macro or
>     `macro_rules!`;
>   - or it uses `${concat}` or `concat_idents!`.
> - **Module loads.** Any `mod` token in a macro invocation's tokens, including a list
>   macro's, makes that invocation's region hold any name. A `mod` token in a `macro_rules!`
>   transcriber does the same for the definition and for every invocation of that macro in
>   the document.
>
> Any other macro, a macro defined in another document included, stays a user macro.
>
> These rules read only the regions that producer evidence doesn't settle. A `callee` gap
> that earns ratified positive producer call-coverage credit leaves the read's inventory
> first, for the reads that credit applies to. For Rust, no such credit exists until the
> R1-based replacement of #1690's C5 clause 8 (#1789, #1793) is ratified and built.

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

1. **D: cross-document macros, a fallback follow-up whose value depends on R1's
   schedule.** Once R1-based producer call credit exists, it settles a cross-document
   macro's invocation with no resolver, wherever rust-analyzer covers the document with R1
   accounting (section 2.3). Until then, the producer settles no Rust call gap. The largest
   remaining cause on this repository after A–C, with or without rust-analyzer, is one macro
   defined in `store.rs` and used in nine other documents.

   After R1, D matters only for:
   - producer-less checkouts;
   - documents without R1 proof;
   - caller graphs before Phase 3. Proving such a use sound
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
   - build A–C now, in parallel with #1793 and #1690 slices 3–5 (section 2.4);
   - file D as a follow-up design:
     - if R1-based credit is more than a release or two away, build D after A–C;
     - otherwise, let R1 settle the case on producer checkouts, and revisit D for
       producer-less ones;
   - restate #1788's acceptance in two parts:
     - **now:** without producer call credit (every Rust checkout until R1-based credit),
       the floor falls to the cross-document, rebound-crate and unknown-macro cases. That is
       an estimated 26 → 18 here, with the nine cross-document documents still in it. All
       #1762 regressions and N14–N22 stay `partial`, a fixture covers transitive
       local-macro forwarding, and the 7.4 control holds.
     - **after R1-based credit:** standalone call lists for targets that no macro literal
       names come back `complete` on the documents that credit settles. The test asserts
       the removal of the exact credited gaps separately from whole-answer `complete`
       (section 6).
2. **`candle_core::bail!`: settled.** The supervisor ruled it excluded from the list.
3. **Unqualified trust for the new names (B2).** Not proposed. It would need module-aware
   import tracking. Revisit only if a measurement shows unqualified `select!` matters.
4. **`std::thread_local!` on the list: ratified by the supervisor, 2026-12-20.** It is a
   std entry under the existing qualification rule (unqualified and unshadowed, or
   `std::thread_local!`), and binding-safe for C3. Its tokens keep the nested checks:
   nested macros, `include!`, C4 and `#[path]` (B3).
5. **A pre-existing scope question, outside this note.** C4, and #1738's rule for calls that
   a macro body writes, rely on the **defining** document's text. That text may not be in
   the answer's scope:
   - a caller graph's `app` filter can leave it out, for a macro defined in another app;
   - a dependency's macro has no captured text at all. In expression position it can emit
     a call to a name in the user's crate, or a block with a `#[path]` module, with no
     literal at the invocation.

   In those cases a literal-free invocation keeps no gap. That is #1738's behaviour today,
   and this note doesn't change it. I suggest a separate issue to decide whether an
   invocation of a macro whose definition is outside the scope should keep a gap.
