# Design note: per-answer completeness for file-level references (#1688)

**Status:** Draft for an owner decision. Nothing is built yet. Once the questions at the end
are answered, the amendments are written as proposed and the code follows.

## Problem

[#1674](../amendments/mcp-readonly-pilot-contract/1674-answer-completeness.md) gave call lists
and call graphs a `completeness` summary scoped to their own sites. It left the architecture
answers as they were: `trellis_references`, Explore's `references` aspect, the rules tools and
endpoints. Their MCP envelope is still `partial:true` on every answer
(`src/mcp/architecture.rs`, `envelope_with`), their data says `semanticComplete:false`, and
without `prefix` or `app` the `partialFiles` list is checkout-wide (#837, #932). In the
2026-12-13 benchmark the references trials re-checked Trellis's answers with grep and reads, as
the callers trials did before #1674.

## What already exists to reuse

- **#1674's reader** (`src/store/unmeasured.rs`). It finds the unmeasured source of each
  selected native tuple, probes it with `Probe::{Name, Contains, CallWithin, Within}` and
  counts `Unmeasured {documents, samples}`. It already runs inside the admitted evidence read
  and checks the deadline.
- **#1684's reference inventory** (`mcp_reference_unmeasured`). It uses the native
  `reference` capability gaps, not the `callee` ones, and subtracts the regions that the
  selected producer proved (`semantic_reference_regions`). It already reports
  `referenceCoverage.gapDocuments` beside call lists and graphs.
- **#1674's wire shape** (`src/mcp/projection/completeness.rs`):
  `{status, truncated, boundSites, unprovenSites, gapDocuments, gaps, limits, note}`, with its
  `coverageIncomplete` warning.
- **The references read.** The architecture tools already run inside one admitted read
  (`src/mcp/readers.rs`, `architecture_read`). So a probe at read time sees the same pin as
  the owner-published core, and needs no new admission.

## Proposal

### Surfaces

- **`trellis_references`**, in every `groupBy` mode. A grouped answer carries the completeness
  of its file answer, as it already does for `counts` and `partialFiles`.
- **Explore's `references` headers**: `meta.references.out`, `in` and `users`.
- **Not changed here:** `trellis_rules_check`, `trellis_rules_explain`, `trellis_rules_diff`,
  `trellis_rules_for`, `trellis_endpoints`, the architecture prompt and resource, and the
  browser. Their verdicts rest on the shared rule evaluation and on HTTP evidence. #1684 kept
  both out of the display merge.

### What could hide a reference site

A file-level reference is missing from an answer only when one of these holds:

1. **It lies in unmeasured source of a source document in the answer's scope.** That
   source is:
   - the whole document, for a `partialFiles` row (syntax error, walk bounds,
     `evidence_budget`, a kept file module, unread capture), a failed tuple, or any other
     `partial` tuple, as in #1674;
   - otherwise, its native `reference` gaps that the producer did not prove, under #1684's
     settlement rule.
2. **It is cut.** References pages concatenate to the whole result, and every page carries the
   exact `counts`. `limit` samples sites per edge and reports `omittedSites`, but it never cuts
   an edge or a count. So `truncated` stays `false` (question 7).
3. **It is outside the structural model.** These are the answer's `limits`, short codes
   for what the five `*_LIMITATION` texts already say.

### Probes

- **`out`** (`trellis_references`, Explore `out`): the selected sources. Any uncovered
  region counts (`Probe::Within` over the document). A reference from a source file can name
  any destination, so no name narrows it.
- **`in` and `users`** (Explore, S→M): the documents in S. A region counts when it could
  spell a name that M exposes. That means:
  - the decoded name of each top-level declaration in M;
  - each M file's module name: the file stem, or the directory name for a `mod.rs`,
    `__init__.py` or `index.*` file;
  - for JavaScript and TypeScript, a string literal that holds the file stem.

  This is #1674's `Probe::Name` rule, with its other-spelling cases. Past a bound on the
  number of names (proposed 256), the probe falls back to `Within`, so a large layer or app
  member set never costs more than the `out` probe.

### Counts and labels

- **`boundSites`**: the sites mapped to a destination, structurally or semantically, which
  is `counts.mappedSites` (question 2).
- **`unprovenSites`**: `counts.unresolvedSites`, plus mapped sites whose only proof is stale
  or pending semantic evidence.
- **`gapDocuments`** and **`gaps`** come from the probes above, with at most three
  `path:line` samples. A `partialFiles` row's sample line is its range start.
- **`status`** is `complete` exactly when `unprovenSites` is 0 and `gapDocuments` is 0.
- **The envelope.** `partial` becomes `status == "partial"`, or semantic catch-up
  (`semanticDocumentStatus` counts above 0, today's `data.partial`), instead of always
  `true`. `coverageIncomplete` is present exactly when `gapDocuments > 0`, with #1674's
  message. `syntaxOnly` is unchanged.
- **Placement.** `data.completeness` holds the whole result's completeness on every page, as
  `counts` does. Explore puts it in each `ReferenceHeader`.
- **`partialFiles`.** It is scoped to the selected sources (`paths`, `prefix`, `app`), not
  checkout-wide, since `completeness` now answers whether the scope is whole (question 6).

### Cost

The `out` probe reads only the selected sources' uncovered regions, one document at a time, as
#1674's incoming calls already do over a whole scope. The `in` probe reads S's uncovered
regions once and runs at most the bounded name set over each. Both check the deadline. A slow
scope fails with the retryable `deadline_exceeded`, never with a partial answer.

## Contracts to amend

All of these are new files under `docs/amendments/`, with pointers:

- `mcp-readonly-pilot-contract`: the architecture references section (#129: always `partial`),
  #775's "what stays", the ReferenceHeader of #1584 and #1674's "Unchanged: architecture
  answers" bullet.
- `rules.md`: the References data block (`completeness`, and `semanticComplete` if question 5
  drops it).

This change is independent of #1687/#1716 (contract-v1 `GraphResult`), which is still open.
`toolVersion` moves when the full output schemas of `trellis_references` (and Explore's, if
`ReferenceHeader` is typed there) gain `Completeness`.

## Open questions for the owner

1. **Surfaces.** Is it enough to cover `trellis_references` and Explore's references headers,
   and leave rules and endpoints always `partial` for a later issue? Or must rules check and
   explain be scoped too? Their instances are built from the same references.
2. **Is a structurally mapped site "bound"?** The structural mapping is the contract's own
   proof: proved lexical modules and bounded forwarding. If only semantically mapped sites
   count, then no syntax-only language can ever be `complete`, and Rust needs fresh bindings
   for every site. The proposal counts both kinds and leaves the split in `semanticSites`.
3. **The `in` probe's name set and bound.** Should it use M's top-level declarations, module
   names and JS/TS specifier stems, with a 256-name bound before it falls back to any region?
   Or should it skip names and count every uncovered region in S, which is simpler but much
   coarser?
4. **The `out` probe.** Should any uncovered region count? A sharper Rust rule could require a
   path separator or an identifier in the region, but token trees nearly always have one, so
   it would gain little.
5. **`semanticComplete:false`.** Keep it as a constant, since it says the semantic tier does
   not cover every site, or remove it now that `completeness` answers the question?
6. **`partialFiles` scope.** Should it follow `paths` as well as `prefix` and `app`, which
   would reverse #932's checkout-wide rule for `paths`? Or should it stay as it is, with only
   `completeness` scoped?
7. **Sampled sites.** Is `limit`'s per-edge site sampling (`omittedSites`) not truncation,
   since the edges and counts are whole?
8. **Limit codes.** Should the codes be a fixed list per language in scope, for example
   `cfg`, `macros`, `boundedForwarding`, `dynamicNames`, `unprovedPackages`, derived from the
   existing limitation texts, with the texts left unchanged?
