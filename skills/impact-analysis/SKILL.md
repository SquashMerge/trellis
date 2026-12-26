---
name: impact-analysis
description: Check what depends on a function or method before changing its signature or behaviour, using Trellis incoming calls, references and the architecture rules check. Use before a rename, signature change, removal or behaviour change.
---

# Impact analysis before changing a function

Work in this order: find the declaration, list its callers, look for module-level uses
that are not calls, then check the architecture rules. Keep the first answer's `basis` and
pass it as `expectedBasis` on every later call, so all of them read one snapshot.
`revision_conflict` means the index moved on; start again.

## 1. Pin the declaration

If you know the key (`path::Outer::name`, such as `src/store.rs::Store::read`), use it as the
`target` of `trellis_explore`. Otherwise call `trellis_search` with `match:"name"` and pass
the `kind` and `target` of the hit you mean. A key shared by several declarations (trait
implementations, overloads) returns `candidates`; choose by path and range. The `declaration`
section confirms the signature and line range.

## 2. Callers

`trellis_explore` with the target, `aspects:["callers"]`, `limit:50` and `expectedBasis`.
Production callers come first.

The list is a **name match, not proof**. Read each caller's `bindingMatch` (in
`meta.defaults` when the row leaves it out):

| `bindingMatch` | Meaning |
| --- | --- |
| `boundHere` | A semantic binding proves this call reaches this declaration. |
| `pointsHere` | A binding names this declaration, without proof: another body, such as an override, may run, or the binding isn't current. |
| `pointsElsewhere` | A binding names another declaration, without proof that this one can't run. |
| `noTarget` | No binding; only the callee name matches. |

- Only `boundHere` is proof. Treat the others as possibly affected until the source shows
  otherwise: a stale binding can point elsewhere, so never rule a caller out on
  `pointsElsewhere` alone. Check them at their paths and lines with your own file-reading
  tool.
- `meta.completeness.unprovenBindings` counts the unproven callers the same way, with those
  whose binding isn't current in `stale` instead. The first page counts the whole list.
- `boundElsewhereOmitted` and `pointsElsewhereOmitted` count callers left out because a fresh
  binding proves they call another declaration with the same name.
- While `page.nextOffset` is not null there are more callers. Send it as `offset`, with the
  same `aspects` and `expectedBasis`. Read at that basis, the last page's completeness covers
  every caller. Without it, the last page can't prove the whole list.
- `meta.completeness.status` says how much the list proves:
  - `complete`: every site is listed and bound. It needs no grep, apart from its `limits`.
  - `textual`: every site the text shows is listed or counted, but some aren't proved.
  - `partial`: check the unproven sites and the places in `gapCandidates` (path and line).

After the calls come `use` rows: other places that the type checker resolved to this function.

- `use` is `call` (by another name), `import`, or `reference`: passed on, stored, re-exported,
  assigned to or named in a type. With `maybeCall`, a `reference` may be a call.
- `meta.uses.notFresh` and `filesNotChecked` count what isn't listed because the evidence is
  older or missing. A use that the type checker couldn't resolve isn't counted anywhere, so
  search the text for the name before you rename or remove the function.

Name matching misses calls through function values, trait objects, callbacks,
reflection and macros. For dynamic dispatch, also look at the trait or interface methods
and their implementations.

## 3. References: uses that are not calls

A file target's `aspects:["references"]` reads file-to-file reference sites: imports and
module paths from the syntax, plus the selected producer's call and type bindings (`fresh`
ones, and `possiblyStale` ones labelled so; never `stale` ones). Production and test sites
are separate rows.

- Rows with `view:"in"` are the files that depend on the declaring file. Rows with
  `view:"out"` are what it depends on.
- A directory, app or layer target gives the same for all of its files.
- `paths` globs select the **source** files, never the destinations.
- Page with `offset` until `nextOffset` is null.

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

- `partial:true` means known missing evidence. A caller absent from a partial answer is not
  proven absent. Rules sections nearly always say it, because their evidence is structural.
- `catchingUp:true` on the envelope means the index is behind the disk (startup, watcher
  work or queued requests). The answer is coherent for its `basis` but may miss recent edits,
  including your own.
- `semanticStatus` lists languages whose semantic evidence is `catchingUp` (being refreshed)
  or `needsReimport` (a producer must re-run). Bindings in those languages may be missing or
  `possiblyStale`. `residentFallback` means callers that macros write may be missing, so
  search the text for the name too.
- `warnings` name what is missing, with counts: `unprovenSites`, `unprovenMentions` and
  `unreadSource` are the ones to follow up.

See the evidence-freshness skill for what each freshness state allows you to conclude.

## Report

List the proven callers, the unproven ones you checked by reading source, the
module-level dependents, any rule deviations the change would add, and every gap
(`partial`, truncation, languages without fresh semantic evidence) that limits the
conclusion.
