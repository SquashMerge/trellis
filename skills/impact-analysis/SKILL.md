---
name: impact-analysis
description: Check what depends on a function or method before changing its signature or behaviour, using Trellis incoming calls, references and the architecture rules check. Use before a rename, signature change, removal or behaviour change.
---

# Impact analysis before changing a function

Work in this order: find the declaration, list its callers, search the text for its other
uses, then check the architecture rules. Keep the first answer's `basis` and pass it as
`expectedBasis` on every later call, so all of them read one snapshot.
`revision_conflict` means the index moved on; start again.

## 1. Pin the declaration

If you know the key (`path::Outer::name`, such as `src/store.rs::Store::read`), use it as the
`target` of `trellis_explore`. Otherwise call `trellis_search` with `match:"name"` and pass
the `target` of the hit you mean, with `kind:"symbol"`. A key shared by several declarations
(trait implementations, overloads) returns `candidates`; choose by path and range. The
`declaration` section confirms the signature and line range.

## 2. Callers

`trellis_explore` with the target, `aspects:["callers"]`, `limit:50` and `expectedBasis`.
The rows come in this order: `boundHere` calls, `producerCalls`, `pointsHere`, calls without a
known target or a usable current binding (whatever their label), `pointsElsewhere`, `references`
and `use` rows. Within each group of native calls, production callers come before tests. If the
question is only about some folders, limit the list with `paths`, such as `["src/**"]`. It picks
files, not callers: tests inside `src/` stay, and production code outside it is missing.

The list is a **name match, not proof**. Read each native caller's `bindingMatch` (in
`meta.defaults` when the row leaves it out):

| `bindingMatch` | Meaning |
| --- | --- |
| `boundHere` | A semantic binding proves this call reaches this declaration. |
| `pointsHere` | A binding names this declaration, without proof: another body, such as an override, may run, or the binding isn't current. |
| `pointsElsewhere` | A binding names another declaration, without proof that this one can't run. |
| `noTarget` | No single proved target; only the callee name matches. |

- Only `boundHere` is proof. Treat the others as possibly affected until the source shows
  otherwise: a stale binding can point elsewhere, so never rule a caller out on
  `pointsElsewhere` alone. Check them at their paths and lines with your own file-reading
  tool.
- `meta.completeness.unprovenBindings` counts the unproven callers the same way, with those
  whose binding isn't current, or has no target that Trellis can locate, in `stale` instead. Every page counts the whole list, without the
  `producerCalls`, `references` and `use` rows.
- `meta.completeness.boundBefore` says how many of the `stale` ones older evidence had resolved
  directly, in files that still match it. They aren't proved now, and may belong to a different
  declaration with the same syntax ID. Check them in the source.
- `producerCalls` and `references` rows come from the semantic producer. They have no
  `bindingMatch`; check them too.
- `boundElsewhereOmitted` and `pointsElsewhereOmitted` count calls of the same name that were
  left out because a current binding proves they go elsewhere, on every page for the whole list.
- While `page.nextOffset` is not null there are more rows. Send it as `offset` and change
  nothing else: the same target, `aspects`, `paths` and `expectedBasis`. Without
  `expectedBasis`, the status of a later page is `gaps` (`basisNotPinned`).
- `meta.completeness.status` is about the whole list of calls found by name in the files searched,
  on every page. It isn't about the `producerCalls`, `references` and `use` rows. Only with
  `scope: "callsAndUses"`, as for a type, a field or a constant, it is about the `use` rows too, and
  never `complete`:
  - `complete`: Trellis found no gap in those files, and every such call in the list is bound.
    Calls proved to go elsewhere are only counted.
  - `listed`: every measured call with this name is listed or counted, and nothing that Trellis
    checked forces `gaps`, but something is still open.
  - `gaps`: calls may be missing, no file was searched, or this page wasn't checked against the
    earlier ones.
- `callsInText: "accounted"`, for a Rust function or method, means that a text search of the
  searched files finds no other direct call by this name. It doesn't cover calls that a macro
  builds, or calls through another name or a value.
- `reasons` says what is open. What to do for each:
  - `unprovenSites`: check the calls that aren't `boundHere` in their source.
  - `unprovenMentions`, `gapCandidates`: read the files in `gapCandidates` and compare their number
    with `gapCandidateCount`. If the list is empty or too short, search the text of the searched
    files for the name. Report the files that you couldn't account for.
  - `unreadSource`: look at the files that couldn't be read and at the includes. A text search
    doesn't cover a file that can't be read.
  - `included`: look at the include and at the included source.
  - `macroText`: look at the macro, or at its expansion if you have it. It can build the name from
    parts.
  - `unverifiedInclude`: Trellis couldn't check where an `include!` with `OUT_DIR` leads; it may
    bring in more calls. Find out where it leads, or report that this wasn't checked.
  - For a Rust target, `unreadPlaces` names up to eight of the files for `unreadSource` and
    `unverifiedInclude`, and `unreadPlacesMore` counts the others. Only compact answers have
    them. A full answer doesn't list the rest: its `gaps` are a separate, limited sample.
  - For another language, ask again with `detail:"full"` at the same `basis` and read `gaps`. It is
    only a sample and can be empty.
  - If an answer names fewer files than the reason counts, look at the other includes that matter
    and at what they include.
    For `unreadSource`, the file can be outside `paths`. For `unverifiedInclude`, look for includes
    with `OUT_DIR`. Report what you couldn't check.
  - No answer names the files for `included` and `macroText`. Search the searched files for
    `include!` or for macros. You can narrow `paths` to find an `included` file, but keep the file
    that it includes in `paths`: without it, the reason can change to `unreadSource`.
  - `closureTarget`: ask about the function that contains the closure, if there is one.
  - `exportNotFollowed`: the file exports this declaration in another value, for example with
    `export default wrap(View)`. Search for the files that import this one: users of that value
    may not be listed.
  - `constructorCalls`: Trellis can't search for the calls that create an object here. Search the
    text for `new X(` or `X(`, with the name of the class.
  - `usesNotChecked`: some uses couldn't be checked or listed. See `filesNotChecked`, `notFresh` and
    `notListed` in `meta.uses`, and search the text for the name.
  - `unresolvedUses`: the type checker may have missed a use. Search the text for the name before
    you rely on the list being whole.
  - `noFileSelected`: change `paths` so that they include a file in the function's language.
    JavaScript and TypeScript count as one language here.
  - `basisNotPinned`: ask again with the first page's `basis` as `expectedBasis`, or start again
    at offset 0.
- `gapCandidates` names each file once, at its first place (`path` and `line`): search the rest
  of that file for the name too. It lists at most eight files;
  `gapCandidateCount` counts them all, so compare the two.

At the end come `use` rows: other places that the type checker resolved to this declaration.

- `use` is `call` (one that the calls above leave out, such as a call by an import's other name),
  `import`, or `reference`: passed on, stored, re-exported with `export`, assigned to or named in
  a type. With `maybeCall`, a `reference` may be a call. Without it, read
  the place: it can still be one.
- The imports are at the end of the list. Read that far: a re-export with Rust's `pub use` is an
  `import` too.
- `meta.uses.notListed: "tooMany"` means that there are uses, but too many to list. Ask again with
  narrower `paths`.
- `meta.uses.notFresh` says how many of these rows are `possiblyStale`: they rest on older
  evidence, and may belong to a different declaration with the same syntax ID. Check them in the
  source. `meta.uses.filesNotChecked` counts files whose current text has no usable evidence, or
  whose evidence was cut short. After an edit that can include unchanged files, whose uses are then
  missing. A use that
  the type checker couldn't resolve isn't counted anywhere.

**Even `complete` is only about calls found by this name.** More `use` rows can follow on later
pages. They list the imports, re-exports and uses as a value that the type checker resolved.
Search the text for the name to find uses that the list may have missed. Follow each to the
places that use it: a new name (`export { decode as load }`) to its calls, and a callback
(`register(decode)`) or a variable to the code that calls it, which may never spell the name.
For dynamic dispatch, also look at the trait or interface methods and their implementations.

**`callees`**, what the function itself calls, has the same three words, but no `bindingMatch` and no
`gapCandidates`. A proved target can be a trait or interface method; that doesn't say which
implementation runs. What to do for each reason:

- `unprovenSites`: check the rows without a current binding that names a target.
- `unmeasuredSource`, `closureCallsLeftOut`: read the function's source and its closures.
- `noFileSelected`: change `paths` so that they include the function's own file.
- `basisNotPinned`: as for `callers`.
- `observedOnly`: check that this handler really belongs to the endpoint. The list has only the
  calls in the observed part of it.

## 3. References: when a file moves

You don't need this when one function or method changes. Before you move, rename or remove a
file, ask for `aspects:["references"]` with its old path as the target. It lists
file-to-file sites: imports and module paths from the syntax, plus the selected producer's
call and type bindings (`fresh` ones, and `possiblyStale` ones labelled so). Production and
test sites are separate rows.

- Rows with `view:"in"` are the files that depend on the declaring file. Rows with
  `view:"out"` are what it depends on.
- A directory, app or layer target gives the same for all of its files.
- `paths` globs select the **source** files, never the destinations.
- Page with `offset` until `nextOffset` is null, and change nothing else.

A public type or function used from other apps or packages widens the change. Check the
file's `endpoints` aspect too when the function is an HTTP handler.

## 4. Architecture rules

When the checkout has `.trellis/rules.toml`, read the `rules` aspect:

- on each file you will touch: its layer, what that layer may use, and its deviations. A path
  that doesn't exist yet works too with `kind:"file"`, and says which rules the new file will
  have;
- on the workspace, with `paths` set to the files you touched: the checker's rows, deviations
  first.

If the change adds a dependency, check the target's layer: an upward edge deviates, and a
cross-peer or shared-to-ordered edge deviates by default, unless the rules file's
`[layer_policy]` allows it (`peers = "allow"` or `shared_outbound = "allow"`).

To see one instance's evidence, make the row's `nextCall`. Don't write an `instance` by hand.

`rules` left out as `rules_not_found` means there is no rules file; skip this step. A
`building` failure is retryable after `retryAfterMs`.

## Partial answers and boundaries

- `partial:true` means that evidence is missing or unproved, or that more pages follow. An item absent from such
  an answer is not proven absent. By default, `callers` and `callees` don't say it: `status` says how
  the list stands, and `page.nextOffset` whether rows follow. With `detail:"full"` they can say it
  only because rows follow, even when the status is `complete`. Rules sections nearly always say
  it, because their evidence is structural.
- `catchingUp:true` on the envelope means the index is behind the disk (startup, watcher
  work or queued requests). The answer is coherent for its `basis` but may miss recent edits,
  including your own.
- `semanticStatus` lists languages whose semantic evidence is `catchingUp` (being refreshed)
  or `needsReimport` (a producer must re-run). Bindings in those languages may be missing or
  `possiblyStale`. `residentFallback` means callers that macros write may be missing, so
  search the text for the name too.
- `warnings` name what else is missing or old, with counts. For calls, the `reasons` of
  `meta.completeness` come first.

See the evidence-freshness skill for what each freshness state allows you to conclude.

## Report

List the proven callers, the unproven ones you checked by reading source, the imports,
re-exports and other uses you found by searching, the files that depend on a moved file, any
rule deviations the change would add, and every gap (`listed` or `gaps` with their reasons,
`partial`, truncation, languages without fresh semantic evidence) that limits the conclusion.
