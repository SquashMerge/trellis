# Quieter diagram defaults

> **Summary (not part of the contract).** Frontend display defaults that quiet Sequence and Class diagrams without changing stored evidence. For everyday use, see [File → method → sequence](file-method-sequence.md).
> - Sequence shows calls and control flow and hides routine steps behind **Show all steps**. Uncertainty and truncation notices must stay visible.
> - The class-diagram section is history: [amendment #1585](amendments/class-diagram-contract/1585-declarations-only.md) removed its arrows and related-class chooser.
> - Later amendments apply; they are linked at the rule or written into the page.
> The rules below win.

Simplify verbose sequence labels and large class views with repeated paths and member lists.
Simplify defaults, not evidence. Frontend-only; DO NOT edit native extraction, API, cache/schema,
providers or inspected repositories. Preserve snapshots/tokens/views/notes/budgets.

Sequence display (#594): web/sequence-model.js holds the display projection; web/sequence.js and
web/sequence-pele.js share it.
- Calls-first is the default. Hide standalone writes, bindings, returns and deferred-definition
  leaves until Show all steps. Keep admitted measured calls/collapsed entry previews in order,
  enclosing branch/alternative/loop/try scope, concise unknown/protocol boundaries and early-exit
  context. Retain extractor-labelled uncertainty even in non-boundary rows: Python setter/iteration
  effects, Python/Java/Rust unresolved loop protocols/transfers and JavaScript unknown exception paths.
  Ordinary writes/bindings and call-free controls without explicit uncertainty stay behind Show all.
  Hiding a return's value text must not make a later call appear unconditional.
  Keep every original step/call ID/range in the DTO; selection receives the original object.
- Known generated continuation guard (exact label, no alternate) can use a quiet labelled guard rail
  rather than full alt box. It must remain visibly conditional; not an ordinary unconditional suffix.
  Other branches/loops/try keep structured frames. No merging/removing guards or alternatives.
- Retained context uses quiet rows/small indicators rather than full-width boxed paragraphs.
  Uncertainty remains visible in concise labels. Full original labels remain in aria/title/inspector;
  Show all steps restores admitted non-call rows and full labels/frame presentation, using the same
  setting as incidental-call disclosure. Call lanes/collapsed entry previews stay unchanged.
- A zero-call view says non-call behavior may be hidden and offers Show all steps; it never says
  the method does nothing. Unknown markers and truncation warnings remain visible. This display
  projection cannot recover calls omitted by server limits: visible 200, seed 150/callee reserve 50,
  work/depth/participant bounds are unchanged.
- Synthetic regression example (not an observed run): call prepare_handler -> write -> nested-definition boundary ->
  continuation guard with PipelineStep/Pipeline calls and return. Assert all IDs/ordering, immutable DTO, guards,
  callback original fullstep, keyboard and full-detail restoration. Existing grouping tests stay valid.

### Historical class interaction design

The class interaction design below predates the declarations-only renderer. The related-class
chooser, hierarchy, arrows, bundled references and unmatched hint nodes described here are not
current behavior. The current view shows declaration cards and member type text, without
relationship edges. See [Class diagrams](class-diagrams.md) and the
[proposed #1585 amendment](amendments/class-diagram-contract/1585-declarations-only.md).

Class owner: web/classes.js web/classes.css tests/classes-ui.test.cjs ONLY.
- Default starts with ONE focus class; no automatic24node spiderweb. Members show by default within
  the diagram size bounds (#559), with member counts and a reversible Members toggle. Qualification/path via disclosure/tooltip,
  not repeated on everycard bydefault. All original source/method actions retained.
- Right-click/visible menu Show related classes opens a bounded chooser (source-backed related names,
  directions/kinds, qualified identity todisambiguate); user chooses specific class(es) to add, not all24.
  Can use currentAPI unchanged: seed + expanded as selected related actualclass roots(max12), backend
  returns union neighborhoods; default render ONLY seed and expanded selected IDs. Every chosen class
  must remain visibly rooted/connected with actual originaledges. Reload fresh resets selection.
- Show all returned classes explicit reversible control for current boundedAPI result, not fullworkspace.
  Keep selected focus/expansions stable across detail toggle. Unmatched terminal hints available explicitly;
  do not infer types. API limits/stale/401/403/409/current session safeguards stay. Failed action recovery stays.
- One arrow per ordered class pair (bundle relationkinds, no reverse/direction invention), concise textual
  label (e.g. field / returns), not floating number soup. Every underlying relationship and original range
  stays accessible in collapsed evidence disclosure; callbacks unchanged. Bounded readable compact layout.
- Search results collapse after choosing class, reversible Change class action. Compact status line,
  one candidate caveat, diagnostic/evidence details folded. Add controls dynamically or coordinate IDs root.
- Existing rightclick/ShiftF10/touchmenus, ariaexpanded restoration and queued-scroll fix MUST survive.
  No source fetch except explicit action. Test focuseddefault, chooser add subset, member reveal, edge
  bundle preserving identities/directions, fullgraph/detail toggle, session/revision/failedrequests.

Root owns app.js shell.js index.html docs/deploy and browse-ui/shell-ui tests. Root will shorten surrounding
copy and add any requested toolbar IDs. Coordinate quickly. No global changes outside ownership.
No external assets/dependencies. Keep charcoal/flameorange/localfont theme, 13px+ primarylabels, contained
mobile scrolling.
*Amended by [#1576: quiet diagrams keep the SquashMerge palette](amendments/quiet-diagram-contract/1576-squashmerge-palette.md): the SquashMerge brand palette replaces charcoal/flame-orange.*
Public tests are synthetic; private screenshots/validation stay outside the public repository.
Run owned Node tests, report all changes/tests/freeze. Use synthetic methods/classes for public browser tests.
