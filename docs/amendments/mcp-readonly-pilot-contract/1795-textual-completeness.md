# Amendment (#1795): a `textual` status for incoming calls

- **Issue:** [#1795](https://github.com/SquashMerge/trellis/issues/1795)
- **Owner ruling:** on 2026-12-20 the owner ratified `textual` with [the design note](../../design/1795-textual-completeness.md#9-owner-rulings)'s question 10, under Prime's conditions, and accepted every other recommended answer: a code spelling in a gap is `partial` with a candidate, `partial` stays `true`, no aliases, no references or call graphs in 0.3, the residual risk only under the pinned captured-text promise (questions 2–6 and 8); #1802 first (question 7); at most 5,120 bytes per incoming-calls header (question 9)
- **Date:** 2026-12-20
- **Ratification:** Ratified by the owner on 2026-12-20
- **Amends:** [#1674 the summary](1674-answer-completeness.md#the-summary),
  [#1674 labels](1674-answer-completeness.md#labels),
  [#1700 completeness of a page](1700-call-list-paging.md#completeness-of-a-page),
  [#1802 include-capable gaps](1802-include-signals.md#include-capable-gaps),
  [#1790 the marker](1790-list-status-on-first-row.md#the-marker),
  [#1790 payload](1790-list-status-on-first-row.md#payload)

`toolVersion` is **75** (previously 74, #1790), the merge batch's value.

**The status.** The completeness of `trellis_incoming_calls`, and of Explore's declaration
`callers` sections, adds `textual`.

- **What it promises:** every name-matched site in measured source is listed, or counted as
  left out with a way to list it. A token search for the declared name over the searched
  documents' captured text at the basis, outside comments and the literals #1738 and #1788
  skip, finds no occurrence in unmeasured source outside the documents that `gapCandidates`
  names.

  *Amended by [#1813: a helper attribute's string is no longer skipped](1813-helper-attribute-literals.md).*
  *Amended by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*
- **What it covers:** only that captured text, not other files. It makes no claim that the
  listed sites are all the calls.
- **Other answers** keep `complete` and `partial`.

**Causes.** Each gap document has one cause, the first that applies:

1. `unread`;
2. `include`;
3. `alias`;
4. `name`;
5. `bounds`: a `literal` document whose candidate row did not fit;
6. `literal`;
7. `unverifiedInclude`: the only signal is a direct, proved-built-in
   `include!(concat!(env!("OUT_DIR"), "/…"))` whose literal holds only plain descending
   segments and no escape;
8. `included`: a direct include of a captured, searched document whose own text spells
   the name; the text, not the measurement, is accounted for there;
9. `macroText`.

*Amended by [#2154: a module's file must be indexed](2154-module-files.md).*

*Amended by [#2154: when a text search finds no further call](2154-calls-in-text.md).*

**`unverifiedInclude` (owner ruling 10).** It is an all-name gap for `complete`, as #1802
has it. For `textual` it doesn't block, under these conditions:

- its destination is unverified, and is exposed as an include beyond the textual claim, not
  as generated output. `unverifiedIncludes` counts every document that holds one, whatever
  its cause, and drives the `gaps` sample, the note and the warning;
- a destination among the selected captured documents is searched there, and other bytes
  are outside the promise;
- it blanks no spelling the ordinary scan keeps;
- it never takes the place of another cause in its document;
- it supports no repository-wide or expanded-call absence claim.

**Status rule.** `complete` is unchanged, over #1802's gap test. Otherwise the answer is
`textual` when:

- it is not truncated;
- it is not a `segment:"producer"` page;
- it covers the whole relation: offset 0, or a pinned last page (#1700);
- no document is `unread`, `include`, `alias`, `name` or `bounds`.

Otherwise it is `partial`. `textual` has the same `limits` as `complete`.
*Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#the-three-words).*

**Summary.**

- `gapCandidates` names each `name`, `alias` and `literal` document once, at its first
  occurrence, in path order, as `{path, line, cause, region, unverified:true}`. A row is
  added while there are fewer than 8 and the list stays within 2,048 encoded bytes. A
  `literal` document whose row isn't added is `bounds`.
  *Amended by [#1690: a candidate that is a listed producer call says so](1690-producer-call-rows.md#gap-candidates).*
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#the-reasons).*
- `unverifiedIncludes` counts the documents holding an `unverifiedInclude` shape, from a
  record kept apart from the document's cause, whatever that cause and whatever the status.
  A document whose cause is `include` because of another signal still counts. It is 0
  exactly when no searched document holds such an include.
- `gaps` samples, each with its `cause`, first the `unread`, `include` and `bounds`
  documents, then every document `unverifiedIncludes` counts (as `unverifiedInclude`), each
  group in path order: at most 3, within 1,024 encoded bytes.
- `causes` counts every document, revision-wide blockers included, and the counts sum to
  `gapDocuments`.
- The note holds fixed text and integers only, at most 640 encoded bytes. Its
  searched-document count is the answer's searched scope. It doesn't count revision-wide
  blockers outside that scope; the `include` clause names those separately.
- The whole summary is at most 4,608 encoded bytes.

**Labels.** The envelope's and the section's `partial` is `status != "complete"`.
`coverageIncomplete` keeps its rule. For incoming calls its message is fixed text, counts and
cause codes, with no path or name. Each whole encoded warning object (code, message and
provenance) is at most 256 bytes.
*Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#where-it-is).*

**Marker and payload.** #1790's `list.status` may be `textual` on incoming-call rows only.
For the same retained rows and hints, a response may exceed its pre-#1740 shape by at most
5,120 bytes for each incoming-calls header it carries: the 4,608-byte header and two
256-byte warning objects. Every other header keeps #1790's bound.

**Unchanged:** outgoing calls, call graphs, every references answer, `referenceCoverage`,
`limits`, the response caps and the lone-row rules.

## Built with it

These follow from the rules above:

- **No C3 carve-out.** The design note's carve-out (signal 2) is not built. E0659 rules out
  only an include's own expansion re-binding its path; it does not rule out a `macro_rules!
  include` bound beforehand from a file this reader never captured (`#[macro_use] mod …;`).
  So an `include!` in a document that #1788's C3 makes binding-open stays unproved, as #1802 left it: an
  item-level include, `OUT_DIR` shape or not, is an `include` blocker.
- **Built identifiers** (P9). `concat_idents!`, `paste!` and `${concat(…)}` build identifiers
  that no text search finds. A region holding one could hold any name, for `complete` too, and
  for `textual` it is `macroText`, which is not promised. Any `${…}` metavariable expression
  is `macroText` at its place, in a document unmeasured whole (parser recovery) too.
- **Decoded literals.** A kept literal with escapes is also judged by its decoded value, so
  `"op\x65n_store"` is a `literal` candidate. A raw literal (`r"…"`, `r#"…"#`, `br"…"`) has no
  escapes and is judged as written.
- **Documents read whole.** A Rust document unmeasured whole (parser recovery) is also read as
  one recorded region, under its own identity, so it gets the same causes (a built identifier
  is `macroText`) and the same `OUT_DIR` disclosure. Its raw text is still matched by name, so a
  spelling anywhere in it is `name`.
- **Scope and order of revision-wide blockers.** A #1802 blocker the answer's scope keeps is a
  searched document; only `include` documents the scope leaves out are counted as outside it.
  Blockers are visited in the same path order as the other gap documents.
- **Code wins over literals.** A spelling of the name in code, an alternate one included (a
  Kelvin sign for `K`), is `name` whatever a kept literal spells earlier in the document.
- **Bounded classification.** Each document is classified in one pass over its kept literals
  and one over its code. Once a candidate row or a gap sample does not fit its byte cap, no
  later document's row is tried, so an answer reads at most 19 line prefixes.
