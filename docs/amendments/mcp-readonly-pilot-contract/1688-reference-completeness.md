# Amendment (#1688): file-level references report their own completeness

- **Issue:** [#1688](https://github.com/SquashMerge/trellis/issues/1688)
- **Owner ruling:** on 2026-12-17 the owner accepted all eight recommendations of the [design review on PR #1730](https://github.com/SquashMerge/trellis/pull/1730#issuecomment-7796446778), and asked that each gap say why it is partial as a stable cause code, so that the largest causes can be counted and closed next. A second ruling the same day, to reduce false partials, keeps a structural proof as the fallback for a binding that is not fresh. A later ruling the same day rejected excluding unresolved sites in M's own files (see the rejected alternative below)
- **Date:** 2026-12-17
- **Ratification:** Ratified by the supervisor on 2026-12-17 under the owner's amendment-ratification delegation (2026-11-08). It implements the owner's 2026-12-17 rulings on #1688: all eight answers recommended in Prime's design review were accepted; the strict structural fallback was accepted; excluding unresolved sites in M's own files was dropped (Prime's two-pin counterexample). Prime's source review cleared it (issuecomment-7817547835).
- **Amends:** [Architecture references and reviewed rules (#129)](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129), [#775 references group by directory or package](../../mcp-readonly-pilot-contract.md#amendment-775-references-group-by-directory-or-package), [References data](../../rules.md#references-data), [#1584 metadata](1584-explore.md#exact-metadata-and-closure), [#1674 labels](1674-answer-completeness.md#labels)

`toolVersion` is **70** (previously 69, #1684 by #1721), the merge batch's value.

Every `trellis_references` answer was `partial:true`, and without `prefix` or `app` its
`partialFiles` named the whole checkout's partly read files (#932). In the 2026-12-13
benchmark agents re-checked references answers with grep, as they had re-checked call lists
before #1674. File-level references now say, per answer, whether the relation they report is
whole and proved, and, when it is not, which documents could hide another site and why.
`complete` is a claim about the structural architecture model of `references:v2`, not about
compiler resolution or calls.

## Surfaces

- `trellis_references`, in every `groupBy` mode: `data.completeness`.
- Explore's reference headers: `meta.references.out`, `in` and `users` each carry the
  `completeness` of their own relation, in both detail modes.
- Unchanged: rules check, explain, diff and for; endpoints; the architecture prompt and
  resource; the browser; the CLI (`trellis references` and its JSON); and the shared rule
  inputs. They keep their own contracts.

## The relation and its sites

The relation is the one the answer reports, selected before sampling and paging:

- **Outbound** (`trellis_references`, Explore `out`): the recorded sites of the selected
  sources. Standalone selects `paths ∩ prefix ∩ app` (an absent filter is unconstrained);
  Explore selects `M∩S`.
- **Inbound** (Explore `in`, observed `users`): the sites of the sources in S mapped to a
  member of M. The relation also takes every site in S that could reach M without being
  shown to:
  - a site with a residual (an unresolved site, or a mapped site with an unproven part),
    which could reach any destination;
  - a mapped site whose targets are not proved: a stale claim of a target outside M cannot
    rule the site out.

  These are counted, never added to the inbound rows. An empty M has an empty relation.
- **Rejected alternative: leaving out unresolved sites in M's own files.** It was rejected
  because it is unsound. The relation can hold rows between M's own files, so an unresolved
  site there can be a missing row, including one through a facade outside M. The design
  review's counterexample has M = {`consumer.rs`, `provider.rs`} and S = {`consumer.rs`}.
  While the outside `facade.rs` forwards `Original as Other`, the site
  `use crate::facade::Renamed` is unresolved. Changing only the facade to forward
  `Original as Renamed` makes that same site a bound consumer → provider observed user.
  Leaving the first site out would have reported a false `complete`. So an unresolved site in
  a file of M stays unproven.

A site with no target and no residual resolved to nothing outside its own file. It is not in
the relation only when that result is current: a structural resolution, or a fresh binding.
A semantic external exclusion that is not fresh, laid over an unresolved structural site,
proves no such absence, so that site is unproven. The legacy rows are unchanged. External targets are destinations like any other in an outbound answer; an
inbound answer's destinations are M's native files only.

Each recorded site is classified once, before sampling, from what proves its file or package
link, for both native and #1684 producer evidence:

- **Bound:** it has a target, no residual, and either a structural mapping (proved lexical
  modules and bounded forwarding, as `references:v2` resolves them) or a fresh semantic or
  authenticated producer binding. A semantic binding that is not fresh still proves the site
  when the site's structural resolution, computed beside it, independently yields exactly the
  emitted destination set with no residual. This is the structural fallback. Any
  disagreement leaves the site unproven: another target, one target more or less, or a
  structural residual. It is one flag kept in the site's existing proof record, which costs
  no extra bytes. A historical document's anchored sites have no structural resolution, so
  they have no fallback.
- **Unproven:** every other site in the relation: a residual, an unresolved site, or a
  binding whose only proof is stale, historical (#620 `olderBasis`) or pending. A stale binding
  whose structural resolution names a different target contradicts it, so it is unproven. So
  is a pending claim with no target: its structural link is not among the answer's rows.

`boundSites + unprovenSites` counts each site once, so a site that is mapped and also has a
residual is unproven, not both. The legacy `counts` (`mappedSites`, `unresolvedSites`,
`semanticSites`) are unchanged and are not this partition. Freshness is read at the answer's
pin, after a reused source is rebased (#1310), never from the sampled sites.

## Searched documents and gaps

The searched documents are the outbound answer's selected sources, or every source in S for
an inbound one with a nonempty M. They are chosen from the admitted, scoped identities before
any site row is read. So a selected source admitted without its text (#576), which has no
site rows, is still searched, and is a gap with its cause. A searched document is a **gap document** when its source
could hold another site of the answer:

- any native `reference` gap that #1684's settlement does not discharge for the selected
  producer and basis; or
- the whole document, when that inventory cannot be credited: a failed tuple, a `partial`
  tuple for any reason other than recorded opaque token trees, a source admitted without its
  text (#576), or a document without a reference inventory.

No name, path or call test narrows it: under aliases and re-exports a reference need not
spell its destination (`use crate::facade::Renamed` maps to a file declaring `Original`).
Each gap document counts once. Its sample is its first uncovered place, or line 1 when the
whole document is uncovered; a `partialFiles` row is not the probe. Every gap has one
**cause**, a closed code:

| Cause | The document's source is uncovered because |
| --- | --- |
| `opaqueMacros` | recorded opaque Rust macro or attribute token trees that no producer reference region proves |
| `syntaxError` | the parser recovered from invalid source |
| `walkBounds` | syntax lies beyond the native walk's depth or visit bounds |
| `parseBudget` | the parse exceeded its per-file work budget; only the file module was kept |
| `evidenceBudget` | the native evidence exceeded its per-file budget; only the file module was kept |
| `oversized`, `notUtf8`, `nonRegular` | capture admitted the source without its text (#576) |
| `extractionFailed` | the native tuple failed |
| `noReferenceInventory` | the document has no reference inventory to credit |
| `other` | any other partial tuple |

*Amended by [#1979: names that scip-typescript makes up](../producer-provisioning/1979-numbered-names.md): a searched JavaScript or TypeScript file is also a gap document if it has a use that Trellis didn't measure, at a place where scip-typescript uses a made-up name. If this is the file's only gap, the cause is `other`.*

*Amended by [#1995: names in several files](../producer-provisioning/1995-names-in-several-files.md): the same holds for the names it covers.*

*Amended by [#1958: a path or import in a measured macro is a gap](1958-macro-paths.md): the grouped read below covers the documents and recorded gaps. Measured macros are read separately for each file, from the same snapshot, with a deadline check for each macro.*

The probe reads only the admitted snapshot, in one grouped read, checks the deadline per
row, and reads a document's leading bytes only for a sampled line. A slow scope fails with
the retryable `deadline_exceeded`, never with a partial answer.

## The summary

```
completeness:{status:"complete"|"partial", truncated:false, boundSites:UInt,
  unprovenSites:UInt, gapDocuments:UInt,
  gaps:[{path:Path,line:UInt,cause:Cause}] (at most 3),
  gapCauses:[{cause:Cause,count:UInt}], limits:[Limit], note:Text}
```

- **`status`** is `complete` exactly when `unprovenSites` and `gapDocuments` are 0.
  *Amended by [#1856: an answer that selected no file isn't `complete`](1856-references-no-file.md).*
- **`truncated`** is always false. The summary describes the whole selected relation before
  paging. Per-edge site sampling (`limit`, `omittedSites`) is not truncation, and the
  ordinary `page.nextOffset` and Explore section offsets say which rows remain. Every page of
  one basis, and every `groupBy` mode, repeats the same summary.
  *Amended by [#1740: a `trellis_references` page repeats its completeness](1740-page-completeness.md#references).*
  *Amended by [#1744: Explore's structure section carries the same summary](1744-explore-structure.md#rows-and-metadata).*
- **`gapCauses`** counts the gap documents by cause (`count`), most documents first, then by code.
- **`limits`** is `structuralConventions`, then the language codes of the searched documents
  (`rustNames`, `javascriptNames` for JavaScript and TypeScript, `pythonNames`, `javaNames`),
  the existing compact limitation IDs (#1672). The `limitations` texts are unchanged. Gaps
  and evidence modes are not limits.
- **`note`** gives the unproven count and the gap documents with their causes, or says the
  relation is proved, then one fixed sentence about structural conventions.
  *Amended by [#1790: the note no longer ends with the structural conventions sentence, and a list's first row carries its status](1790-list-status-on-first-row.md#notes).*

## Labels

- **`trellis_references`:** the envelope's `partial` is `completeness.status ==
  "partial"`, instead of always `true`. `coverageIncomplete` is present exactly when
  `gapDocuments > 0`, with null provenance, before `syntaxOnly`; its message gives the count
  and the first gap's `path:line` and cause. `syntaxOnly` is unchanged.
  *Amended by [#1856: `noFileSelected` when no file was selected](1856-references-no-file.md).*
- **Explore's `references` section:** its labels combine the `out` and `in` labels under the
  section rules (#1584 merge: `partial` is either's, warnings joined by code), instead of
  taking only `out`'s.
- **Observed users:** the `users` header carries its own completeness. The containing rules
  section's labels and verdicts are unchanged.
- **Kept:** `data.partial` and `semanticDocumentStatus` stay the checkout-wide catch-up
  diagnostics they were, and no longer reach the envelope; a historical or pending site of
  the relation is counted in `unprovenSites` instead. `semanticComplete` stays the constant
  `false`: it describes the semantic tier, a different claim. `partialFiles` keeps its scope
  (#837, #851, #932) as a diagnostic inventory, not an input to the label.

## Catalog

Only `trellis_references`' full output schema changes (`--full-output-schemas`): it adds the
closed `ReferenceCompleteness` definition and the required `data.completeness`, which refers
to it and carries its explanation as the property's `description`. The tool description and
the default advertised envelope, which names only top-level envelope fields (#1673), are
unchanged. Explore's sections are open objects, so its schema is unchanged too.
