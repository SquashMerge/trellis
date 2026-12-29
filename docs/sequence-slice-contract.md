# File / method / sequence vertical slice

> **Summary (not part of the contract).** How Trellis builds static Sequence diagrams from one snapshot. For everyday use, see [File → method → sequence](file-method-sequence.md).
> - Sequences show static possible paths, never runtime traces, and never run repository code.
> - Enriched views use one semantic producer per language or fall back visibly to syntax only.
> - The final historical notes section is partly replaced by the rules above it.
> The rules below win.

## Current resolved sequence contract (#378)

The sequence is a static possible-path view, not an observed runtime trace. Its syntax
adapters preserve measured call IDs, source ranges, evaluation order, guards, alternates,
hidden entries and nested boundaries. Semantic enrichment never flattens or reorders them.

`SequenceView.revision` and `POST /api/sequence.expectedRevision` are `IndexPin` values,
not integer revisions. All evidence and declaration targets are read inside the same
selected SQLite transaction. No provider, filesystem read or index request is performed
by enrichment. Callee bodies are expanded only as described under #522 below.

The store uses, at that selected snapshot, the sole published semantic producer whose
profile covers the seed's language (owner ruling 2026-10-30, #483, amending #392). Zero
producers preserves the syntax-only DTO (with `semantic.reason`, #522). Multiple producers for the seed's language
preserves syntax and adds `multiple semantic producers for <language>; showing syntax`; it
never picks or merges producers. Published producers that do not cover the seed language
also preserve the plain syntax-only DTO, including receiver hints, without semantic labels
or declarations.

A measured call step may contain `callEvidence`:

- `boundaryReason`: the call-graph engine's `none`, `external`, `unresolved`, `ambiguous`,
  `dispatch`, `stale`, `nodeLimit`, or `missingEvidence`.
- Optional `resolution`, `dispatch`, `freshness`, and `provenanceId`: the selected semantic
  binding/provenance fields, not the older graph-model resolution enum.
- Optional `externalPackage` `{manager,name,version}` (#450): only for `external`, the package
  field of the selected binding's SCIP symbol (`version` null for `.`); absent for local or
  malformed symbols. It is a producer claim for in-context library lookup, never a target,
  lane or resolved library declaration.
- Optional `dispatchTarget` `{id,name,kind,path}` (#557): only for a `dispatch` boundary with
  an exact internal binding, the declaration it names (a trait, interface or prototype
  method), not a runtime body. It takes no lane and never expands.
- `target`: present only for a fresh exact resolved internal direct/constructor target
  located in this snapshot. It is the exact participant ID, not lexical receiver text.

Resolved participants have `declaration: Symbol`; the seed has the same witness in an
enriched view. Navigation uses that declaration with `view.revision`. Ambiguous candidates,
external symbols, dispatch possibilities, stale targets and missing evidence never create
a target lane or declaration action. The legacy step `resolution` stays absent; it is not
a competing source of semantic truth. Syntax participants are hints, not declarations.

Every measured occurrence is classified by the shared engine **before grouping**. Graph
answers retain their existing grouping and navigation behavior. Groupable repeated calls
therefore retain distinct sequence IDs, source positions and evidence. Chain previews
represent only their first measured call, not a guessed terminal target.

`semanticWarnings` carries the engine's structured warnings (omitted when empty); their
messages also appear in `warnings`. Existing syntax warnings are preserved. No warning
code or resolution is invented by the browser. Bounds remain 200 shown steps, 20 participant
columns (#558, below) and depth 24, with a separate 2000-step work bound (#536, below). If a resolved target cannot fit, its boundary is `nodeLimit`, its target is
absent, and the view is truncated with an explicit participant-limit warning.

### Participants, expansion and incidental calls (#522)

This amends "no callee-body expansion" above, per #522 (owner's 2026-10-31 live review).
Enrichment still performs no provider call, filesystem read or index request: every body
it adds is read from the same selected snapshot.

- `SequenceView.semantic` is `{tier, producerId?, reason?}`. `tier=semantic` names the sole
  producer whose fresh bindings enriched the view. `tier=syntax` keeps the syntax-only DTO
  (its source-hint lanes included) and gives the reason: the producer note (zero producers,
  none covering the language, or several), the seed document's coverage not selected or not
  `complete`/`partial`, or no measured call of the seed having a fresh selected binding
  (stale or missing evidence). One fresh binding is enough to enrich; the seed's other calls
  then keep their own `stale` or `missingEvidence` boundaries. A seed with no measured calls has nothing
  to fall back from: it reports `tier=semantic` with the producer, and none of its steps
  carries call evidence.

  *Amended by [#1881: a binding in the seed's closures counts](amendments/sequence-slice-contract/1881-closure-bindings.md): a fresh binding of a call in one of the seed's closures is enough too.*
- Each exact direct/constructor target (contract-v1 dispatch, #470) is a participant. The
  first call to each function/method target has the target's own measured body expanded as
  that call step's `children`. Expanded steps carry `lane` (the participant whose body they
  belong to; absent for the seed's own steps) and IDs prefixed by the expanding step's ID.
  They are enriched by the same engine rules, recursively. A target already on the expansion
  path (recursion) or already expanded is drawn as an arrow only. A body that would exceed
  the shown-step, work or depth bound in the whole view (#536, below) is not expanded
  (all or nothing), the view is truncated and a warning names it. Other dispatch, ambiguous (#466, one edge), unresolved, external and
  stale calls stay boundaries.
  *Amended by [#2016: a call to a `const` that holds a function](amendments/contract-v1/2016-const-functions.md): such a `const` is a participant, but its function isn't expanded.*
- A syntax heuristic never hides a call with a fresh exact internal target (for example a
  repository-defined JavaScript `console.log`); it and its expanded body stay visible.
- A standalone call step whose boundary reason is `external` (the standard library or any
  other package) is incidental. `incidentalSteps` counts them; unless `showAll`, they are
  `hidden` and counted in `hiddenSteps`. A chain group whose calls are all hidden is hidden.
- `callEvidence.semanticBasis` is the selected binding's captured basis, as MCP reports it.
- Depth 24 bounds the step tree to 24 levels, as the browser renderer already did: a step
  on the 24th level that still nests becomes one `boundary` ("Depth limit: behavior
  omitted.") at its own range. The Rust adapter bounds its syntax
  recursion separately, at 96 levels, so deep syntax that adds no steps keeps its calls.

### Visible and work step bounds (#536)

Owner ruling 2026-10-31 (#536, on #531): hidden incidental steps do not consume the
200-step bound. This amends the #522 bullets above, where hidden steps counted.

- **Visible bound: 200 shown steps.** A step counts only if it is shown; a `hidden` step
  (an incidental call, a hidden logging wrapper) and anything it nests do not. The seed's
  incidental calls are hidden first, then the seed is kept in pre-order (a step, its
  `children`, then its `alternate`) up to its 200th shown step; everything after that,
  hidden steps included, is omitted. A callee body is hidden the same way before it is
  admitted, and is expanded only if its shown steps fit in what is left.
- **Work bound: 2000 steps, hidden ones included.** It bounds computation, so hostile
  input stays bounded however many of its steps are hidden. A language adapter builds at
  most 2000 steps of one body, and a callee body is not expanded when the steps the view
  keeps (the seed's, after its visible cut, and every admitted body), its own included,
  would exceed 2000. Each target's body is built at most once, so a refused body costs no
  more than one build. A Rust chain group is a step too: grouping is presentational and
  stops, with a warning and nothing measured lost, before a body would pass 2000 steps.
  Depth 24 and 20 participants are unchanged.
- **Show all respects the visible bound.** With `showAll` nothing is incidental-hidden, so
  every step counts: the seed stops at its 200th step and a callee body that does not fit
  is not expanded, exactly as above.
- **Typed truncation.** `truncatedBy` lists, in this order, the bounds that truncated the
  view: `visibleSteps`, `workSteps`, `depth`, `participants`. It is omitted when none did
  (`truncated` may still be set by an adapter's other limits, which keep their warnings).
  The visible bound's warning is "Sequence step limit reached (200 shown steps); later
  behavior is not shown."; a refused body names itself ("Sequence step limit reached; the
  body of X is not expanded.", "Sequence work limit reached; …").
- A syntax-only view (any `semantic.tier=syntax`) applies the same visible and work
  bounds; only the adapter's own hidden steps are hidden there.
- `incidentalSteps` and `hiddenSteps` count the steps the view keeps.

### Folded early returns and the seed reserve (#542)

Owner ruling 2026-10-31 (#542, after #541's measurement of `coordinate`). It amends the
two sections above.

- **Folded `?`.** In Rust, a `?` whose direct operand (through parentheses) is a measured
  call no longer draws its own "?: continue only on success; otherwise early return"
  branch. The branch, with its early return as `alternate`, moves to that call step's
  `folded` list. The call then means "may return early", and the browser appends that
  marker to its row (a chain group shows it when one of its calls carries it, collapsed or
  not). A `?` on anything else keeps its branch: a value, a field or tuple index (even of a
  call's result, `make().f?`), an await. The operand call is the one evaluated last, also
  when it sits under its own arguments' continuation guards (`outer(x?, y())?`).
- **Folded guards.** An "only if the preceding path continues normally" guard folds into
  the nearest call before it that carries a folded `?`, provided only plain calls (which
  cannot leave the path themselves) come between them. The guard also moves to that call's
  `folded` list, and its children (the guarded rest of the block or expression) follow the
  call at the same level instead of nesting. Any other guard, such as one after an `if`
  that returns, a `break` or an opaque boundary, is unchanged.
- **Lossless.** Every folded step keeps its ID, label, kind, range and alternate. The step
  inspector lists them as "Folded control flow" disclosures with their early return. Folded
  steps are not shown rows, so they do not count toward the visible bound. They do count
  toward the 2000-step work bound.
- **Incidental.** A call that may return early is control flow, so it is never incidental,
  even when it is bound external: it stays shown.
- **Seed reserve: 150 + 50.** When one of the seed's first 150 shown steps is a call that
  can expand, the seed's own shown steps stop at 150 (`SEED_STEPS`). A call can expand when
  its fresh exact internal target is a function or method other than the seed itself, the
  same structural test expansion applies; a class constructor target keeps its lane but
  reserves nothing. The other 50 of the 200 shown steps (more when the seed is shorter) are
  left for the bodies its first calls expand, admitted all or nothing in call order as
  before. A seed with no such call there keeps all 200, and
  so does a syntax-only view. When the seed is cut at 150 the warning is "Sequence step limit
  reached (150 shown steps of the method, 50 reserved for callee bodies); later behavior is
  not shown.", typed `visibleSteps`.
- **Show all** applies the same split: nothing is incidental-hidden, the seed stops at 150
  shown steps, and bodies share the remaining 50.

### Trivial accessors and logging calls (#543)

Owner rulings 2026-10-31 (#543). They amend the #522, #536 and #542 sections above.

- **Incidental reasons.** Each incidental step carries `incidental`, one of:
  - `external` (#536);
  - `logging`;
  - `accessor`.

  All three are hidden unless `showAll`, counted in `incidentalSteps` (and in `hiddenSteps`
  while hidden) and shown under the one "Show/Hide N incidental calls" toggle. The
  inspector labels them "hidden: external call", "hidden: logging (naming heuristic)" and
  "hidden: trivial accessor" (with "(shown by Show all)" when shown). An incidental call is
  never expanded, even when it has a resolved target.
- **Lanes.** A hidden accessor or logging step takes no participant lane and has no
  `target`; its `callEvidence` keeps the binding (`boundaryReason: none`), and the browser
  accepts that only for a hidden incidental step. With Show all the step is shown, so it
  gets its lane and target as any resolved call, within the 20-lane cap.
- **What the toggle counts.** `incidentalSteps` and `hiddenSteps` count steps, not calls:
  the receiver and argument steps hidden with a logging call or accessor (an attribute
  lookup, a branch in an argument) count with it, so one call can count as several.
- **Logging (all languages, syntax and semantic views).** A call whose callee is
  `<receiver>.<level>(…)` is hidden under the naming rule, where:
  - `<receiver>` is `log`, `logger`, `LOG`, `LOGGER`, `_log`, `_logger`, `self.log`,
    `self.logger`, `this.log`, `this.logger` or `console`;
  - `<level>` is `trace`, `debug`, `info`, `warn`, `warning`, `error`, `fatal`, `critical`
    or `log`.

  So are the Rust macros `trace!`, `debug!`, `info!`, `warn!` and `error!`, bare or under
  `log::`/`tracing::`. In more detail:
  - The steps evaluating the call's receiver and arguments (the steps just before it inside
    its source range) are hidden with it.
  - A Rust logging macro is a boundary that continues, so it no longer guards the
    statements after it.
  - A warning says the rule is a naming rule.
  - This subsumes the JavaScript `console.log`/`console.debug` rule.
  - **The owner exception to #522's rule:** a logging call stays hidden even when fresh
    exact evidence resolves it to a local wrapper. Show all reveals it.
- **Trivial accessors (semantic views only).** A call with a fresh exact binding is
  incidental when its target declaration's own body, read from the selected snapshot, is
  one statement that either returns a field or assigns a plain name to a field:
  - **Returns a field:** `self.f`/`this.f`; in Rust also `&self.f`, `&mut self.f` and
    `self.f.clone()`; in Java also a bare name that the native declarations list as a field
    of the enclosing class and no parameter, varargs included, shadows (an identity
    method such as `T id(T x) { return x; }` never qualifies). Python skips a docstring
    that is a plain string literal; an f-string executes, so it is behavior.
  - **Assigns a field:** `this.f = v`/`self.f = v`; in Java also `f = v` under the same
    field rule.

  The rule is the same for Java, Rust, Python, JavaScript and TypeScript. The steps evaluating its
  receiver and arguments are hidden with it, except a call that can expand (by the same
  structural test as the reserve, in the seed and in every expanded body). An unresolved
  `getX()` is never an accessor: the name alone never qualifies.
- A call that may return early (#542) is never incidental, and an operand subtree that
  holds one is not hidden with the call it feeds. Operand subtrees are hidden whole: every
  step they nest is marked and counted.
- Rust `::log::`/`::tracing::` macro paths and JavaScript optional calls (`console?.log`)
  match the same rule. Constructors (Java constructors, a JavaScript or TypeScript `constructor`, Python
  `__init__`) are never accessors, and a setter assigns with plain `=` only.

### Readable large sequences (#558)

Owner issue #558 (2026-10-31 re-dogfood). It amends the sections above: the participant bound
and #542's "any other guard is unchanged".

- **One column per type or module.** Every participant of an enriched view (the seed and each
  exact target) carries `column` `{id,label}`, and the browser draws one lifeline per
  `column.id`:
  - Rust: the `impl` type (`impl Trait for Foo` is `Foo`), else the trait, struct or enum,
    else the module (the file stem, or the directory of a `mod.rs`, plus inline modules).
    An `impl` block whose type has no name (`impl Tr for [u8]`) or is its own type parameter
    (`impl<A> Tr for A`) is its module's. A self type by a path that does not start at
    `crate`, `self` or `super` may be foreign, so it keeps that path (`fmt::Error`) and
    never joins a local type's column.
  - JavaScript, TypeScript, Java and Python: the class, else the file (Python: the module).
  - A closure or nested function is in the column of whatever encloses it; an anonymous
    class defers outward.
  - A Rust type's `impl` blocks join across files when the snapshot declares at most one
    type of that name. With several, nothing says which an `impl` implements, so its blocks
    stay apart by file, inline module and the path as written: two module-level types are
    never conflated. Types are not resolved here, so an imported foreign type with a local type's bare name
    (`use other::Error; impl Tr for Error`) reads as the local one.
  - Two columns that read the same are told apart in `column.label`: by path, and by line
    within one file.
  - A syntax hint has no `column` and stays its own lane; a syntax-only view is unchanged.
- **Identity.** A column is a display grouping that proves nothing about receivers. `target`,
  `lane`, `participants[].declaration` and the inspector keep the exact method. Each exact
  target stays a participant. A column of one method keeps that method's open action; a
  column of several has none, and its arrows open their own targets from the inspector.
- **Bound.** The 20-participant bound counts drawn columns (`MAX_COLUMNS`), the seed's included.
  A target in a drawn column always fits, so `participants` may hold more than 20 entries;
  a target needing a 21st column is `nodeLimit` as before, typed `participants`.
- **Arrow labels.** The compact diagram labels an arrow with its row number
  and the target declaration's name, not the call's source spelling. Rows and frame headers
  use the compact labels, at most 72 characters; a collapsed chain whose entry call draws no
  arrow may run longer. Its entry call ID stays in the preview metadata and the inspector;
  it is not drawn. The #594 calls-first display projects the diagram from original DTO objects:
  standalone writes/bindings, return text and deferred-definition leaves stay hidden by
  default. Admitted measured calls, enclosing branch/alternative/loop/try
  frames, unknown/protocol boundaries and concise early-exit context remain visible. No call list
  replaces conditional scope. Options → Show all steps restores admitted non-call rows and exact
  DTO text, using the same setting that reveals incidental calls. This does not change backend
  visible 200/seed 150/callee reserve 50, work/depth/participant bounds or recover clipped calls.
- **Size.** Each method opens at its own size (no text under 12 px) and the panel scrolls.
  "Fit to width", offered only while the diagram is wider than the panel, shrinks it on
  request, for that method and its redraws. The Files preview keeps fitting its column.
  Once a tall diagram has scrolled its headers away, a copy of the column names stays over
  the panel.
- **Folded guards after `if` and `match`.** An "only if the preceding path continues normally"
  guard also folds into the nearest `if` or `match` before it, in every language, provided
  only plain calls come between them and that step's own frame draws an exit: a `return` or
  `throw` step, or a call carrying a folded `?`. The guard moves to that step's `folded`
  list and its children follow the step at the same level, exactly as under #542. The row
  is marked "may exit early". A guard after anything else is unchanged: an `if` whose only
  exit is an opaque boundary or a `break`, a loop, a kept `x?` branch, an opaque boundary,
  or a guard frame that was kept.
- **Empty state.** When a view has steps and every one is hidden, the browser draws no
  diagram. It says "Only standard-library calls (N hidden)." when every hidden step is an
  external call into Rust's `std`, `core` or `alloc` by its `externalPackage`, "Only external
  calls" when all are external, and "Only incidental calls" otherwise. The full view offers
  "Show all steps", the same request as Options → Show all steps. A view with no admitted
  measured calls instead says that non-call behavior may be hidden, never that the method has
  no behavior. Any retained unknown/control markers and truncation warning stay visible.
- **JavaScript and TypeScript source hints.** As in the other adapters, the last syntax lane is reserved:
  excess hints share the unknown-operations lane and stay measured calls, so a view with
  many hints is neither truncated nor loses its arrows once enrichment resolves them.

### Interactions view (#636)

Owner issue #636 (2026-11-02), with the owner review on #638 (2026-11-02: the view shows only
interactions between entities). It amends the #594 calls-first default above for the Sequence
view of an enriched view only. It is presentation: no DTO field, evidence, bound or contract
meaning changes, and the server response is the same.

- **When.** The Sequence panel opens an enriched view (`semantic.tier=semantic`) that shows
  at least one measured call in Interactions. A syntax-only view has no columns, and a view
  with no shown call has nothing to place, so both keep calls-first with its context markers
  and empty states; so does the Files preview. Options → Show all steps, and its shortcut,
  draw exactly what they drew before.
- **Arrows.** An arrow is a measured call with a verified exact target whose column differs
  from the column the call runs in (its `lane`'s column, or the seed's). Arrows keep source
  order and their #558 labels and row numbers; only arrows are numbered rows. A cross-column
  call's expanded body is drawn under it, so a nested chain (`Inbox → FrameWindow`) leaves its
  callee's column. A cross-column call in a nested callable's (closure's) body is an arrow from
  the column that encloses it, like any other.
- **Returns and activations.** After a cross-column call's body, a dashed, unlabeled return
  goes back to the caller's column, and an activation bar spans the callee column from the
  call to the return. They mark only that the following steps are the caller's again, as the
  DTO's order already says: not an observed return, value, timing or runtime activation.
- **Loops.** A loop that encloses an arrow is drawn as a UML loop frame around its arrows,
  tagged "loop", with the guard "[may exit early]" only when its frame draws an exit (calls-first's
  mark: a `return`, `throw` or `exit` in it) or a step in it carries a folded `?` or guard
  (#542, #558). The frame is not a row and takes no row number. Nested loops nest frames.
- **Branch and callee frames (#907, owner ruling 2026-11-11).** A branch or try that encloses
  an arrow is drawn as a UML `alt` frame around its arrows, or `opt` when it has no alternate
  (an `if` without `else`, one `match` arm). Its header is the compact label calls-first draws
  for it (#558); each `match` arm is a branch of its own, so an arm with an arrow is a nested
  frame. A same-column call whose expanded body encloses an arrow is drawn as a frame labelled
  with its callee's declaration name, around that body's arrows. Like a loop frame, neither is
  a row or takes a row number, and neither counts toward any bound. A branch, try or
  same-column call that encloses no arrow still draws nothing.
- **Everything else draws nothing.** Internal steps (effects, boundaries, branches and loops
  without an arrow), same-column calls without an arrow in their body, nested callables and
  calls without an exact target draw no row, badge or note. A chain, a callback block or a call
  without an exact target that encloses an arrow draws no frame; its arrows draw in its place.
  The status line gives one count, "Interactions · N internal steps hidden": the shown DTO
  steps that draw nothing. Show all steps draws them.
- **Inspector.** Selecting an arrow shows the same step and evidence as the step view.
- **Empty.** An enriched view whose shown calls draw no arrow draws no diagram and says why,
  with "Show all steps": "All calls stay within <seed column>." when every shown call has an
  exact target; "All resolved calls stay within <seed column>; N calls have no exact
  target." when some do not; "None of the N calls has an exact target, so no arrow is drawn
  between columns." (or "The one call has no exact target, …") when none does.
- **Renderer.** Pele draws the arrows, returns, activations and loop, branch and callee
  frames. It draws a callee frame as a shaded region whose first statement is a
  note naming the callee (#907). Pele validates the returns, activation count, frames and
  notes it draws, as it validates rows.
- **No second renderer** (#1007, owner ruling 2026-11-13). When Pele cannot draw a view, the
  diagram area shows "This Sequence could not be drawn: <reason>" in the empty state's
  styling. Nothing else is drawn in its place. This covers an unavailable renderer, a
  presentation limit (Mermaid or SVG bytes, SVG node count, the structural caps) and a
  render or validation failure, at the first draw and at a later group redraw.
  In the Sequence view the status line (`#sequence-state`) also ends with that sentence.
  In the Files preview a first draw lists it in the ⓘ notes instead, and its status line
  counts the note; a failed later group redraw appends the sentence to the preview's
  status line.

### Interactions bound after filtering (#663)

Owner issue #663 (2026-11-03). It amends the #536 visible bound and the #542 seed reserve
for the Interactions view only. The visible bound counts internal steps that Interactions
never draw, so a cross-column call after 200 internal steps was cut before it could be drawn.

- **Request.** The browser's `/api/sequence` request adds `interactions:true` when it is not
  showing all steps. Without it, with `interactions:false`, or with `showAll:true`, the
  response is the bounded view above, unchanged (calls-first, the Files preview, Show all).
- **Candidates.** With `interactions:true`, an enriched view that shows a call keeps the
  seed and expands callee bodies within the work (2000), depth and participant bounds, but
  not the 200-step visible bound or the seed reserve. A syntax-only view, or one with no
  shown call, is drawn calls-first and keeps the visible bound.
- **Arrow bound.** The browser draws at most 200 arrows, in source order, after filtering.
  Internal steps use none of that room. When arrows are cut, the status line says
  "truncated: N later interactions not shown"; an omitted arrow is not counted as an
  internal step. `truncated` from the server now means a work, depth or participant bound,
  and the status line says "truncated by sequence limits".
- **Files preview.** The preview keeps the bounded view. Open full reuses its DTO unless
  that DTO was truncated, in which case it requests the Interactions candidates.

The browser draws an expanded step's arrows and notes from its `lane`, shows the tier and
reason in the sequence status line, and offers a "Show all steps" / "Show interactions"
(or "Show calls" for a syntax-only view) shortcut (the same `showAll` setting as Options →
Show all steps, not a separate incidental toggle).

Typed integrity, busy and pin failures abort the entire response, never returning a
partially enriched view. Lanes/arrows prove static declaration targets only: no runtime
receiver identity, timing, activations or return edges are inferred.

### HTTP interface hops across apps (#853)

Owner issue #853 (split from #685 and #686 with the owner's approval, 2026-11-09), under the
owner's #686 addition of 2026-11-04. A Sequence reaches another app only at a matched HTTP
interface: a client call that the #788 interface evidence matches to a route of another app
is drawn as a labelled boundary hop into that route's handler. The evidence meaning is the
[contract-v1 Sequence hop amendment](semantic-evidence/contract-v1.md#interface-evidence-amendment-sequence-hops-853).

- **Read.** The browser's `/api/sequence` reads the view's client calls (each step's
  `callId`) against the interface evidence of the view's own revision, from the
  architecture core the owner published for it under the current rules file. The read never
  waits for that core or asks for one, and it never fails the Sequence: `interfaces.state`
  says how it went. `ready` was read; `notMeasured` has no core for the revision yet (the
  owner builds every head's) or it was not kept; `unavailable` means the rules file or the
  evidence failed. Busy storage is returned typed, like every other read. A view with no
  call, or in a checkout with fewer than two apps (no interface is extracted), has no
  `interfaces`, so its wire is unchanged.
- **Hop.** A call matched to a route whose handler is in another app than the call (both
  ends assigned to apps, as `trellis_rules_check` assigns files) carries `interface`:
  `kind:"http"`, the route's `method` and `pathTemplate`, `confidence` (`exact`, `template`
  or `wrapperInferred`), `clientApp`, `serverApp`, `handlerKind` and `participant`. The
  participant is the handler's declaration, `kind:"interfaceHandler"`, drawn in the column
  `app:<server app>` («app» lane), one lane per app. A call matched within one app, or with
  an end in no app, is not a hop and is drawn as before.
- **Arrow.** The hop's arrow goes from the column the call runs in to the app lane, in place
  of the call's own target (a wrapper such as `api` keeps its expanded body, drawn on its own
  lane). Its label is `[NNN] <method> <path template> · <confidence> · structural match, not
  proof`, with `wrapperInferred` written "wrapper-inferred". The confidence and the caveat are
  never cut; a long template is. In Interactions the arrow has its return and activation like
  any cross-column call. A syntax-only (calls-first) view draws the same arrow.
- **Shown.** A hop's call that arrived hidden as incidental (an external `fetch` or client) is
  shown, and `hiddenSteps` and `incidentalSteps` no longer count it.
- **Unresolved.** A client call matched to no route carries `interface` with `confidence:
  "unresolved"`, its own `method` and `pathTemplate` when readable, and no `serverApp`,
  `handlerKind` or `participant`. It stays a boundary: it draws exactly what it drew before and
  no handler is guessed. The inspector says "unresolved: no route matched · a missing match
  proves nothing".
- **On demand.** The hop does not expand the handler's body into the view. The inspector's
  **Open handler sequence**, and the lane header when the lane has one handler, open the
  handler's own Sequence (in its app) at the same revision.
- **Status line and inspector.** The status line adds "N HTTP interface hops (structural
  matches, not proof)" and "N unresolved HTTP calls", or "HTTP interfaces not measured yet for
  this revision" / "HTTP interfaces unavailable". The inspector names the route, the
  confidence and the two apps, and says the match is by method and path, not proof the
  request is sent.
- **Bounds.** Hops add at most one participant per distinct handler of the view's calls, and
  one lane per server app, within the unchanged bounds (Prime2 review on #885). A server app's
  column is admitted like any target's: when 20 columns are drawn already, the handler gets no
  participant, the call keeps its `interface` without one (the inspector says it was not
  drawn) and the view is truncated by `participants` with the usual warning. A revealed
  incidental call counts toward the 200 shown steps in every view the visible bound applies
  to (all but the Interactions candidates, #663): the same cap runs again and truncates by
  `visibleSteps`. `hiddenSteps`, `incidentalSteps`, `interfaces` counts and the handler
  participants describe only the steps kept. The work, depth and arrow bounds are unchanged.
- **Show all.** Show all steps keeps the source text and adds the hop's route: its evidence
  label is `HTTP interface hop · <method> <path template> · <confidence> · structural match,
  not proof`.
- **Chains.** A hop inside a call-chain group whose calls were all hidden (a Rust
  `client.get(..).header(..).send()` with external bindings) reveals the group around it too,
  before the shown-step cap, so the hop is reachable (Prime2 second review on #885). The
  chain's other calls stay hidden incidental calls. Because a collapsed chain previews its
  first call only when every member is shown, the browser opens a chain that holds a hop
  expanded, as #646 opens highlighted chains. The drawn hops equal the status line's count.
- **Wrapper lane.** A wrapper whose call is a hop keeps its own lane for its expanded body,
  so the body's arrows start from the wrapper's column.
- **MCP.** No MCP tool returns a Sequence; `trellis_show` opens this browser view, which
  draws its hops. No MCP output changes.

### Callbacks that hold an interaction or a hop (#888)

Owner issue #888, ruled option C on 2026-11-10: a callback's body is expanded only when it
holds a hop or another meaningful step; every other diagram stays exactly as it was. Before
#888 a callable passed to a call (`browseRequest(async () => api("/api/sequence"))`) was
always a boundary, so `loadSequence`'s hop into the daemon was never reached.

- **Callback.** A boundary step at exactly the range of an indexed function that is itself
  an argument expression of one of the owner's measured calls: an arrow or function
  expression, a Rust closure, a Java or Python lambda, alone in parentheses or as a Python
  keyword argument at most. The innermost such call is the call it is passed to. A function
  declared inside an argument (a Rust `fn` in a block argument) is not passed and stays a
  boundary, as do callables outside a call (Prime review on #891).
- **Shown when.** Its body, built and enriched like an expanded callee's, holds:
  - an **interaction**: a shown, non-incidental call whose exact target is drawn in another
    column than the step's own (what Interactions draws as an arrow, #636), in an enriched
    view; or
  - an **HTTP interface hop** (#853) whose handler is drawn, found by the browser read that
    reads interface evidence, in any tier.

  A callback whose calls stay in their own column, have no exact target, or make no client
  call is not shown: its boundary, and the whole view, are what they were before (the
  negative control). The decision is the same in every projection (Interactions,
  calls-first, Show all), so incidental calls never make a callback shown.
- **Block.** A shown callback is a step of kind `callback`, labelled `callback passed to
  <callee> · when and how often it runs is unknown`, with the callback's source range and
  its body as `children`. It goes under the call it is passed to (appended to that call's
  `children`, after any body the call expands) when that call is a later shown sibling;
  otherwise it takes the boundary's place (a Python lambda, whose boundary may leave the
  path, puts the call under a guard). Its steps run on the boundary's lane: a callback runs
  in the column of what defines it (#558). Nested callbacks are decided first; an outer
  callback is shown when an inner one is.
- **Drawn.** Calls-first and Show all draw the block as a plain frame with the
  block's own numbered row. Interactions draw no frame for the block
  itself: its arrows draw in its place, as for a chain (#636). A same-column call it sits
  under is a callee frame around them when that call has an exact target (#907, owner ruling
  2026-11-11).
- **Bounds.** A callback is enriched in one transaction after the view's own steps, so the
  view's own steps, expansions and bounds are unchanged. It is shown only within the bounds:
  the 200 shown steps (except the Interactions candidates, #663), the 2000 work steps, depth
  24 and 20 columns. The block replaces its boundary, so it costs exactly its body, callee
  bodies its enrichment expanded included, counted once: a callback that exactly fits is
  shown (Prime review on #891). A callback that would pass a bound stays a boundary, and the
  view is truncated by that bound with "Sequence <step|work|depth> limit reached; the callback
  passed to <callee> is not shown." (or the participant warning). That includes a callback
  refused before the browser read (too deep, or past the work its candidates share): it keeps
  its measured calls, so when one is a matched hop the read reports the bound instead of
  dropping the hop silently. At most 64 callback bodies are
  built per view (each parses its file); later ones stay boundaries. Hidden steps are not
  searched for callbacks.
- **Candidates.** A callback with a measured call but no interaction keeps its built block
  on the boundary, server-side only and never serialized, for the browser read: when that
  read finds a drawn hop in it, it shows the block within the same bounds, then reveals and
  caps as #853 does. `interfaces` counts only hops in shown steps.
- **Languages.** JavaScript and TypeScript (arrow and function expressions), Rust (closures),
  Java (lambdas) and Python (lambdas), wherever the indexer records the callable as a
  declaration. Interactions need the language's semantic producer; hops need none.
- **MCP.** No MCP tool returns a Sequence. No MCP output changes.

## Original syntax slice notes

The notes below record the initial syntax-only slice; current revision and semantic DTO
rules above supersede its historical integer-revision and targetless descriptions.


Primary interaction: indexed file tree -> expand file INLINE to methods -> click method ->
sequence diagram alongside tree. This uses no provider calls. Keep existing inspector/question
features accessible but secondary. Preserve selected root and explicit expansion.

Shared language-neutral behavior DTO (src/behavior.rs; no tree-sitter here):
SequenceView {revision:u64,seed:Symbol,participants:Vec<Participant>,steps:Vec<SequenceStep>,warnings:Vec<String>,hiddenSteps:usize,truncated:bool}
Participant {id:String,label:String,kind:String} kind method/internal/boundary; seed id is symbol.id.
SequenceStep {id:String,kind:String,label:String,path:String,range:SourceRange,callId:Option<String>,target:Option<String>,resolution:Option<Resolution>,children:Vec<SequenceStep>,alternate:Vec<SequenceStep>,hidden:bool}
Kinds: call,branch,loop,try,return,throw,await,boundary,note,effect (strings wire; use enuminternallyifdesired).
Target is participant id for call arrows. Branch children true body, alternate false/else; try children try body,
alternate catch/finally grouped labeled nodes. No fabricated caller/return edges. Bare return/throw are notes.
All real call steps keep original callId/resolution/source range. Unresolved targets boundaryparticipants;
do not present same receiver text as provenobjectidentity. Calls on selectedmethod receiver mayuse self.
Do NOT use lexical start-byte order as evaluation order for nestedcalls: arguments/receiver evaluatedbeforeouter.
Represent &&/||/??/conditional evaluation as guarded branches, not unconditionalcalls. Function/callback/class
bodies not executed by declaration: explicit boundary, no flattening. Async marks await boundaries, nottimeline.
Loops are fragments not unrolled. Return/throw terminate sameblock; remainingcode markedunreachable/omitted
withwarning, never shownexecutingafterreturn. Exceptionpaths notassertedwhenunknown.
Unsupportedcomplexcontrol => source-linked boundary/warning; never quietlyfabricatebehavior. Evidence is
static possible paths, NOT observed runtime order. Bounds max200steps/20participants/depth24 failsofttruncated
warning; sourcequotes/labels bounded. The current calls-first display and incidental-call rules above
supersede the original detail default; all admitted evidence stays available through Show all steps.
This is deterministic heuristic selectivity, NOT claimed semantic consequentialness. Source-links mandatory.

JS adapter src/behavior_js.rs builds the neutral DTO from cached SourceFile, selectedSymbol, measuredcalls.
Root exports modules. Keepgraphschema/storagebackwardscompatible: derivebehaviorfromcachedsourceatrequesttime
inthisfirstslice; graphmodeldownstream/renderingneverimportsJSgrammar. Signature agreed:
behavior::build_sequence(revision:u64, seed:&Symbol, file:&SourceFile, calls:&[CallSite], show_all:bool)->Result<SequenceView>
This dispatcheslanguage to behavior_js::build(...sameargs)->Result<SequenceView>. Unsupportedlanguage error.

Catalog/API workerowns src/store.rs src/http.rs tests/browse_http.rs (notexistingtests unlessneeded).
GET /api/files?revision=N&offset=0&limit=200 -> {revision,items:[{path,language,methodCount}],nextOffset:number|null}.
Optional `q` (1–256 bytes, no control characters) keeps only paths containing it, ASCII case-insensitive, across the whole pinned catalog before paging (#447).
GET /api/methods?revision=N&path=... -> {revision,items:[{symbol:Symbol,consequential:bool,reason:String}],truncated:bool}.
Methods = indexed Function/Method includingnestedmethods labeled bynames/path ranges; no class/moduleasmethod.
Conservativeheuristic only hide accessor/trivialreturnliteral/identifier methods ifdemonstrablytrivial; otherwise
include. If trivialanalysisnotavailable keepall exceptaccessors labeledheuristic. Neverhidepurechecksjust0calls.
POST /api/sequence {seed:String,expectedRevision:u64,showAll:bool(defaultfalse)} -> SequenceView.
Useonlycurrentcachedsnapshot, revisionchecks, rejectunknownfields/invalidshape, sourcepathmustindexed,
no sourceworkspacefilesystemreads orcommands, auth/host/origin/bodyguardsunchanged. missing404 stale409 bad422.
Storeworkerchooseshelpers butmustsnapshotconsistency. BuildsequenceCPUonspawn_blocking/dbwrapper.
No autoindex/modelcalls. Puremethodclick never callsquestions/ACP/Jev.

UIworker owns web/app.js web/index.html web/style.css tests/browse-ui.test.cjs (existingquestionUITestsreadonly).
Implement actual SVG sequence diagram (noCDN/externalfonts/network renderer). Lifelines, directionalcallarrows,
selfcalls, branch/loop/tryfragments visible; preservehierarchy, don'tflattenalternativesintostraighttimeline.
Renderer module web/sequence.js plainbrowserJS window.TrellisSequence={render(container,view,onSource)};
root/backendworker serves /sequence.js CSPself. UIworker ownsrenderer too.
Safe DOMtextContent/createElementNS no userHTML/mermaid stringinjection. Every step keyboard-clickable source
location through existing showSource helper; horizontaloverflowcontaineddiagramnotpage. Sourceaccessiblelist
orbuttons equivalent; smallscreensusable. Explicit showAllsteps toggles serverrequest. Fileexpandloadsinline
methods and preservesotherbranches; filter searches the whole pinned catalog server-side (`q`, #447), showallmethodstoggle. 200filepages
Loadmore control. Concurrencygenerationsperfile+diagram+session+revision prevents stale successANDfailure,
logout/indexrevision clearcatalog/diagram/state. Showclearloading/empty/unsupported states; labelstaticpossible
paths and uncalibrated heuristics. Preserveexisting rawquery/question features andtests. No inferencecalls.
