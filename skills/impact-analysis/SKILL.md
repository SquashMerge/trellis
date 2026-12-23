---
name: impact-analysis
description: Check what depends on a function or method before changing its signature or behaviour, using Trellis incoming calls, references and the architecture rules check. Use before a rename, signature change, removal or behaviour change.
---

# Impact analysis before changing a function

Work in this order: find the declaration, list its callers, look for module-level uses
that are not calls, then check the architecture rules. Keep the first answer's
`evidenceBasis` and pass it as `expectedBasis` on every later call, so all of them read
one snapshot. `revision_conflict` means the index moved on; start again.

## 1. Pin the declaration

`trellis_find_symbols` with the literal name, or with `lookupKey` when you know the key
(`path::Outer::name`, such as `src/store.rs::Store::read`). Take the `symbolId` of the
one you mean. A key shared by several declarations (trait implementations, overloads)
returns `candidates`; choose by path and range. `trellis_declaration` confirms the
signature and line range.

## 2. Incoming calls

`trellis_incoming_calls` with the `symbolId`, `limit:50`, `compact:true` and
`includeElsewhere:true`. Impact analysis needs every possibly affected caller, and the
default leaves out the `pointsElsewhere` ones. Production callers come first.

The list is a **name match, not proof**. Read each caller's `bindingMatch`:

| `bindingMatch` | Meaning |
| --- | --- |
| `boundHere` | A semantic binding proves this call reaches this declaration. |
| `pointsHere` | A binding names this declaration, without proof. |
| `pointsElsewhere` | A binding names another declaration, without proof. |
| `noTarget` | No binding; only the callee name matches. |

- Without `includeElsewhere:true`, `pointsElsewhere` callers are left out and counted in
  `pointsElsewhereOmitted`, and `bindingMatches.pointsElsewhere` counts them too. The
  count covers only the callers scanned for this page: on a truncated page, a missing
  `pointsElsewhereOmitted` does not mean no caller was left out.
- With `includeElsewhere:true`, `bindingMatches` counts the listed callers per tag, and the
  four counters sum to the number listed. Without it, `boundHere`, `pointsHere` and
  `noTarget` sum to the number listed, and `pointsElsewhere` counts the left-out callers.
- `boundElsewhereOmitted` counts callers left out because a fresh binding proves they call
  another declaration with the same name.
- Only `boundHere` is proof. Treat `pointsHere`, `pointsElsewhere` and `noTarget` callers
  as possibly affected until the source shows otherwise: a stale binding can point
  elsewhere, so never rule a caller out on `pointsElsewhere` alone. Use the returned
  paths and lines to check the callers with your own file-reading tool.
- A non-null `page.nextOffset` means there are more callers. Send `page.nextCall` as
  given until `nextOffset` is null. It carries the answer's `expectedBasis`, so the last
  request recounts every caller at that basis, and its `completeness` covers them all.
  When a hint would be too large to send, `nextCall` is absent: repeat the request with
  `symbolId`, `offset:nextOffset` and that `expectedBasis`. A compact row that leaves out a field has
  its value in `data.defaults`.

Name matching misses calls through function values, trait objects, callbacks,
reflection and macros. For dynamic dispatch, also look at the trait or interface methods
and their implementations.

## 3. References: uses that are not calls

`trellis_references` reads file-to-file reference sites: imports and module paths from
the syntax, plus the selected producer's call and type bindings (`fresh` ones, and
`possiblyStale` ones labelled so; never `stale` ones). Production and test sites are separate. It filters by **source**
(`paths` globs, `prefix`, `app`), never by destination.

- To see what the declaring file depends on, pass `paths:["<its path>"]`.
- To find modules that depend on it, use `groupBy:"directory"` and look for rows whose
  target is the declaring directory. Then repeat with `prefix` set to each source
  directory to get the file-level edges.
- Page with `offset: page.nextOffset` until it is null.

A public type or function used from other apps or packages widens the change. Check
`trellis_endpoints` too when the function is an HTTP handler.

## 4. Architecture rules

When the checkout has `.trellis/rules.toml`, run `trellis_rules_check` with `paths` set to
the files you will touch and `status:["deviates"]` to see the deviations already there.
If the change adds a dependency, check the target's layer: an upward edge deviates, and a
cross-peer or shared-to-ordered edge deviates by default, unless the rules file's
`[layer_policy]` allows it (`peers = "allow"` or `shared_outbound = "allow"`).

To see one instance's evidence: if the instance has a `nextCall`, make that call.
Otherwise call `trellis_rules_explain` with `{schemaVersion:1, rule, target}` copied from
the instance, and add its `destination` only when the rule is `$layers` or `$external`
and the destination is not null. Any other `destination`, including `null`, is
`invalid_request`.

`rules_not_found` means there is no rules file; skip this step. A `building` failure is
retryable after `retryAfterMs`.

## Partial answers and boundaries

- `partial:true` means known missing evidence. A caller absent from a partial answer
  is not proven absent. A call answer's `completeness` says why: unproven sites,
  unmeasured `gaps` to check (path and line), or a cut list. `status:"complete"` needs no
  grep re-check, apart from its `limits`. The rules tools always answer `partial:true` because their
  evidence is structural.
- `catchingUp:true` on the envelope means the index is behind the disk (startup, watcher
  work or queued requests). The answer is coherent for its `evidenceBasis` but may miss
  recent edits, including your own.
- `semanticStatus` on the call tools lists languages whose semantic evidence is
  `catchingUp` (being refreshed) or `needsReimport` (a producer must re-run). Bindings in
  those languages may be missing or `possiblyStale`. `residentFallback` means callers that
  macros write may be missing, so search the text for the name too. `trellis_references`
  has no `semanticStatus`.
- A call graph edge with a `boundaryReason` was not followed. `catchingUp`, `stale` and
  `missingEvidence` are freshness gaps; `dispatch`, `unresolved` and `ambiguous` are
  resolution gaps; `nodeLimit` is a size cut.

See the evidence-freshness skill for what each freshness state allows you to conclude.

## Report

List the proven callers, the unproven ones you checked by reading source, the
module-level dependents, any rule deviations the change would add, and every gap
(`partial`, truncation, boundaries, languages without fresh semantic evidence) that
limits the conclusion.
