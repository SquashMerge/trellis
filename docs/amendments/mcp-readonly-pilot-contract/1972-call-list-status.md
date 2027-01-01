# Amendment (#1972): a call list says on every page how the whole list stands, and why

- **Issue:** [#1972](https://github.com/SquashMerge/trellis/issues/1972)
- **Owner ruling:** "yes I agree with the new order and replacing partial" (owner, 2026-12-26). On the text below: "yes, same terms for the new order and words" (owner, 2026-12-26), which means the terms of [#1966](1966-uses-in-callers.md): it may be merged once the supervisor and both reviewers approve it.
- **Date:** 2026-12-26
- **Ratification:** ratified under the owner's ruling above, after the supervisor and both reviewers approved this text
- **Amends:** [#1674 the summary](1674-answer-completeness.md#the-summary), [#1674 labels](1674-answer-completeness.md#labels), [#1700 completeness of a page](1700-call-list-paging.md#completeness-of-a-page), [#1744 callers and callees](1744-explore-parity.md#callers-and-callees), [#1795 the text](1795-textual-completeness.md#amendment-1795-a-textual-status-for-incoming-calls), [#1790 the marker](1790-list-status-on-first-row.md#the-marker), [#1852 warnings](1852-short-compact-answers.md#warnings-are-codes), [#1852 metadata](1852-short-compact-answers.md#metadata), [#1855 stopping at a closure](1855-graph-through-closures.md#stopping-at-a-closure), [#1856 Explore](1856-references-no-file.md#explore), [#1690 Explore and the graph](1690-producer-call-rows.md#explore-and-the-graph), [#1638 shared paths](1638-incoming-omits-points-elsewhere.md#amendment-1638-incoming-calls-leave-out-pointselsewhere-callers-by-default), [#1966 what stays the same](1966-uses-in-callers.md#what-stays-the-same), [Decision 0012, point 4](../../semantic-evidence/decisions/0012-incoming-calls-syntax-tier.md#decision)

Until now, a page of calls with more calls after it could never say `complete`. It said `partial`,
which could also mean that some calls weren't proved or that source wasn't read. Now every page says
how the whole list of calls stands, and why.

This is about two kinds of lists in Explore: the `callers` of a symbol, and the `callees` of a symbol
or an endpoint. It applies to compact and full answers.

- A **native call** is a call that Trellis measured in the source itself. For `callers`, Trellis
  looks for native calls by the function's name. For `callees`, it lists those in the function,
  including closures that belong to it.
- A **producer call** comes from a type checker's index, for example from inside a macro.

## The three words

`completeness.status` is about the whole list of native calls, even while more rows follow. It speaks
for the source that was searched, at the answer's `basis`:

- **`complete`:** Trellis found no gap in that source, and every call in the list is proved. What
  "proved" means differs for `callers` and `callees`, see below.
- **`listed`:** nothing that Trellis checked forces `gaps`, but something is still open. `reasons`
  names it.
- **`gaps`:** calls may be missing, no file was searched, or the request didn't check that this page
  matches the earlier ones. `reasons` says why.

No word says that a function has no other caller or use. What Trellis never sees is in `limits`, as
before.

**In detail, for `callers`:**

- The list has the calls with this name in the searched files. Calls proved to go elsewhere aren't
  in it, only counted.
  *Amended by [#2005: calls between JavaScript and TypeScript, and `new` of a class](2005-callers-js-ts.md).*
  *Amended by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*
- `complete` means that every call in the list is proved to reach this function.
- `listed` means that every measured call with this name in the searched files is in the list, or
  counted as proved to go elsewhere. In captured source that Trellis didn't measure for calls, it
  checked the text for the name (#1795) and found nothing that forces `gaps`. That check skips
  comments and some strings. It doesn't check text that Trellis didn't capture, and it can't show
  what a macro expands to.
- A list can be `listed` although every call in it is proved.

*Amended by [#1982: an external name that may be the checkout's own](1982-external-may-be-ours.md).*

**In detail, for `callees`:**

- `complete` means that every measured call in the function has a current binding that names its
  target, and that no call in a closure was left out. The target can be a declaration in a trait or
  an interface. That doesn't say which implementation runs.
- `listed` means that every measured call in the function is in the list, but some have no such
  target.
- For an endpoint, only the measured calls in the observed part of its handler count. That the
  handler belongs to the endpoint was only observed, so the status is `listed` at best.

What counts as proof, the source checks and the calls left out as proved elsewhere don't change. The
end of a page alone no longer decides the status.

## The reasons

`completeness.reasons` is a list of codes, in the order of this table. It is empty when the
status is `complete` (a compact answer then leaves the field out), and has at least one code
otherwise. One reason of the first group makes the status `gaps`.

| Reason | Meaning | Its number |
|---|---|---|
| **These make it `gaps`** | | |
| `unprovenMentions` | callers: source that Trellis didn't measure has the name, or another spelling of it, in its code; or a string that may spell the name didn't fit in `gapCandidates` | `unprovenMentions`, files |
| `unreadSource` | callers: a file couldn't be read, or an include or a similar construct may bring in source that the search didn't account for. This holds even outside `paths` where #1802 says so | `unreadSource`, files |
| `unmeasuredSource` | callees: part of the declaration wasn't measured and could hold a call | `gapDocuments`, files |
| `closureCallsLeftOut` | callees: calls in closures that no named function links to this declaration aren't in the list | `closureCallsLeftOut`, calls |
| `closureTarget` | callers: the target is a closure, which has no name to search for | none |
| `basisNotPinned` | this is a later page, read without `expectedBasis`. The numbers cover the whole list at this answer's `basis`, but this request did not check that it matches earlier pages | none |
| `noFileSelected` | `paths` left no file to search for native calls | none |
| **These make it `listed`** | | |
| `unprovenSites` | calls in the list without a proved target | `unprovenSites`, calls |
| `gapCandidates` | callers: a string that a macro or an attribute receives may spell the name. That doesn't prove a call | none, see below |
| `included` | callers: a file includes, with Rust's `include!`, another captured file that spells the name. The text of that file was searched, but not what it becomes where it is included | `included`, including files |
| `macroText` | callers: unmeasured text of a macro or an include can hide the name, for example when a macro builds it from parts | `macroText`, files |
| `unverifiedInclude` | callers: Trellis couldn't check where an `include!` with `OUT_DIR` leads; it may bring in more calls | `unverifiedIncludes`, files |
| `observedOnly` | callees of an endpoint: it was only observed that this handler belongs to the endpoint | none |

*Amended by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*

*Amended by [#2059: `callers` of a JavaScript or TypeScript variable](2059-variable-uses.md).*

*Amended by [#2116: `callers` lists the uses of every declaration](2116-uses-of-every-declaration.md).*

*Amended by [#2154: a module's file must be indexed](2154-module-files.md).*

*Amended by [#2154: when a text search finds no further call](2154-calls-in-text.md).*

**Numbers.** `boundSites`, `unprovenSites` and `gapDocuments` are always there, also at 0. The other
number fields are there only with their reason, except that a full answer always has
`unverifiedIncludes` for callers.

**One cause for each file.** For callers, a file counts for one cause, the first that applies, as in
#1795. `unverifiedIncludes` is counted apart from that. So `unverifiedInclude` can stand beside a
reason that makes the status `gaps`, and never turns that into `listed`. That it alone doesn't make
the status `gaps` is the owner's ruling in #1795. Trellis doesn't know where the `OUT_DIR` include
leads. It still checks the text of every captured file in the search, whether or not an include names
the file. The check doesn't cover text outside the search.

**Candidates.** `gapCandidates` lists each file once, at the first place that Trellis reports for it,
in path order: at most eight files and 2,048 bytes, as in #1795. The name can also be at other places
in the file. `gapCandidateCount` counts all files whose cause is `name`, `alias`, `literal` or
`bounds`. It is there in compact and full answers whenever it isn't 0, even if no file fit in the
list. A candidate with `producerCall: true` still counts, because the producer proved that call and
not the source around it.

**No file to search.** `noFileSelected` is only about the search for native calls. There are none in
the list because no file was searched for them, and that says nothing about the code. Other rows can
still be listed, such as uses from another language (#1966). Neither `closureCallsLeftOut` nor
`closureTarget` comes with it. `basisNotPinned`, `observedOnly` and an `unreadSource` from outside
`paths` (#1802) are still reported beside it.

*Amended by [#2005: calls between JavaScript and TypeScript, and `new` of a class](2005-callers-js-ts.md).*

*Amended by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*

## Every page counts the whole list

- The numbers in `completeness` cover the whole list at the answer's `basis`, on every page. Neither
  the page nor its size changes them. This replaces the rule that only the first page and a pinned
  last page count the whole list (#1700, #1744). Trellis counts once for each request, from the
  list that it reads anyway, and keeps the result while it fits rows on the page.
  *Amended by [#2046: what `callers` says after an edit](2046-answers-after-an-edit.md).*
- `basisNotPinned` is about the request. It changes the status and the reasons, not the numbers. It
  comes on every later page read without `expectedBasis`, and replaces `earlierSitesUncounted`.
- `boundElsewhereOmitted` and `pointsElsewhereOmitted` count all calls that were left out because
  they are proved to go elsewhere. They used to stop at the end of the page. In a full answer,
  `bindingMatches` still counts the labels of the page's rows, and its `pointsElsewhere` adds all of
  `pointsElsewhereOmitted`.

**Reading on.** `page.nextOffset` alone says whether more rows follow, also when the status is
`complete`. Read one section at a time: keep its aspect, the target and the filters, and send
`page.nextOffset` as `offset` and the first page's `basis` as `expectedBasis`. If the index has moved
on, the request fails with `revision_conflict`; start again at offset 0. A matching basis doesn't say
whether the earlier pages were read.

**`truncated`.** There are two of them:

- `completeness.truncated`, in full answers only, is true when more native or producer rows follow,
  when calls in closures were left out, or when the target is a closure. It is false when there was
  no file to search, and when only `use` rows follow (#1966).
- `truncated` and `truncationReason` of the section and the answer still say that rows were cut or
  the text of a call was shortened. A shortened text needs no next page.

## The order of `callers`

Compact and full answers have the same order, so `detail` can change between two pages, although
the pages may end at different rows:

1. native calls proved to reach this function (`boundHere`);
2. producer calls;
3. native calls that point here without proof (`pointsHere`);
4. native calls without a known target, or without a usable current binding;
5. native calls that point elsewhere without proof (`pointsElsewhere`);
6. producer references;
7. `use` rows (#1966).

*Amended by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*

*Amended by [#1982: an external name that may be the checkout's own](1982-external-may-be-ours.md).*

- The calls of group 5 may reach this function, for example through a base class. The answer can't
  prove which do.
- Groups 3 to 5 are those of `unprovenBindings` (#1946). Groups 3 and 5 hold only calls with a fresh
  binding that Trellis can locate and that may run another body. Any other call keeps its label, but
  is in group 4.
- Within each native group: production code before tests, then the target's own file, its directory,
  and the others. Ties go by path, start, end and ID of the call.
- Producer calls and producer references each keep the order of #1690. They have their own evidence
  and freshness, which can be older. So not every row before group 3 is a proved current call.
- `callees` keep their order. Of Decision 0012, point 4, only the order of Explore's `callers`
  changes.

## Where it is

- **The summary** is `meta.completeness` in a compact answer, and
  `meta.native.incoming.completeness` or `meta.native.outgoing.completeness` in a full one. It has
  `scope: "nativeCalls"`, also on a page without a call. Producer rows and `use` rows are never part
  of it.
  *Amended by [#2116: `callers` lists the uses of every declaration](2116-uses-of-every-declaration.md).*
- **The marker** `list` (#1790) stays on the page's first native or producer call, with the same
  three fields: `scope`, `status` and `gapDocuments`. Its `status` is now that of the whole list. It
  still names no next page.
- **Warnings** no longer repeat a reason, in compact and full answers. For these lists,
  `coverageIncomplete`, `noFileSelected`, `observedOnly` and `unprovenSites` are no warnings anymore,
  and `noFileSelected` is no longer in the compact `limits`. Other warnings, such as
  `staleEvidence`, stay. Full answers keep `note` and the places in `gaps`, and
  for callers also `causes` and `unverifiedIncludes`. The `note` says how many files have `OUT_DIR`
  includes that Trellis couldn't check, also when another reason makes the status `gaps`. `gaps` may
  name some of these files.
- **`partial`:** a compact list of calls never sets it. A full one sets it when the status isn't
  `complete`, when rows follow, or when the text of a call was shortened. Other sections keep their
  rules, so the answer as a whole can still be `partial`.

## An endpoint's callees

The list has the calls in the observed part of the endpoint's handler, when Trellis can tell which
declaration that is. Otherwise the section is left out, as before.

- `listed` covers only the measured calls in that part. It doesn't prove that this is the right
  handler.
- The status is never `complete`: without another reason it is `listed` with `observedOnly`. With a
  gap it is `gaps`, with both reasons.
- If the handler is part of a larger declaration, `gapDocuments` and `closureCallsLeftOut` are about
  that whole declaration. The gap may then be outside the handler.

An endpoint's `callers` aren't native calls and have no such status, as before.

## What stays the same

`references`, `rules`, search and the workspace overview, with their `partial` and their warnings.
Also the proofs, the text check of #1795, #1802's rules, the limits on size and time, and the errors.

`toolVersion` is **92** (previously 91).
