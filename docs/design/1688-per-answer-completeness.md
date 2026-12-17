# Design note: per-answer completeness for file-level references (#1688)

**Status:** Decided. On 2026-12-17 the owner accepted all eight recommendations of the
[design review](https://github.com/SquashMerge/trellis/pull/1730#issuecomment-7796446778).
The owner also asked that every gap say why it is partial, as a stable cause code, so the
largest causes can be counted and closed next. The contract text is the proposed
[amendment](../amendments/mcp-readonly-pilot-contract/1688-reference-completeness.md). This
note records the decisions and how they map onto the code.

## Problem

[#1674](../amendments/mcp-readonly-pilot-contract/1674-answer-completeness.md) gave call lists
and call graphs a `completeness` summary scoped to their own sites, but left the architecture
answers out. Before this change:

- every `trellis_references` envelope was `partial:true`;
- the answers carried `semanticComplete:false`;
- without `prefix` or `app`, `partialFiles` was checkout-wide (#837, #932).

In the 2026-12-13 benchmark, agents re-checked the references answers with grep.

## Decisions

1. **Surfaces: references only.** That means `trellis_references` in all three `groupBy`
   modes, plus Explore's `out`, `in` and `users` headers. Rules, endpoints, the CLI, the
   prompt and resource, and the browser keep their own contracts.
2. **Bound sites.** A structurally mapped site is bound when its file or package link is
   proved and it has no residual. A fresh semantic binding or an authenticated producer
   binding also makes a site bound. A site whose only proof is stale, historical or pending
   is unproven.
3. **`in` and `users`: any uncovered region in S counts, for a nonempty M.** No name test
   is used, because an alias need not spell its destination: `use crate::facade::Renamed`
   maps to a file that declares `Original`.
4. **`out`: any uncovered region in the selected sources counts.**
5. **`semanticComplete` stays the constant `false`.**
6. **`partialFiles` keeps its scope**, as a diagnostic inventory.
7. **Sampling is not truncation.** The summary covers the whole relation before paging, and
   every page repeats it.
8. **Limit codes are a closed set** that reuses the existing compact limitation IDs.

The design review's three HOLD fixes are taken:

- **No name probe.**
- **Bound and unproven sites are partitioned once,** from the scoped, unsampled relation.
  That includes the measured unresolved inbound candidates, which are counted but never
  listed.
- **Catch-up stays out of the new label.** Checkout-wide catch-up (`data.partial`,
  `semanticDocumentStatus`) remains a separate diagnostic. Explore's `references` section
  combines the `out` and `in` labels under the section rules.

Later rulings the same day settled two proposals meant to reduce false partials:

- **Excluding unresolved sites inside M from `in` and `users`: rejected by the owner.**
  M-internal rows exist, so the exclusion would be unsound. The design review found a real
  two-pin case: an unresolved import through a facade outside M later becomes a bound
  consumer → provider observed user inside M. A test keeps the first pin `partial`.
- **Structural fallback, strict.** A semantic proof that is not fresh still proves a site
  when the site's structural resolution independently yields exactly the emitted destination
  set with no residual. Any disagreement leaves the site unproven.

The design review also asked for three more changes:

- **Stale targets outside M don't count as proof.** In an inbound answer, a mapped site
  whose targets are not proved stays a candidate even when those targets lie outside M.
- **Unread sources are searched.** The searched documents are chosen before any site row is
  read, so a selected unread source (#576) is a gap.
- **Producer display ordinals** are numbered after every recorded site. Before, they started
  after the last native edge membership only, so they could collide with trailing external
  or unresolved sites.

## How it is built

**Partition (`src/references/completeness.rs`).**
- `record_site` keeps one `SiteProof` per recorded site, before sampling: its ordinal,
  whether it is mapped, whether it has a residual, and its proof. The proof is structural, a
  stored semantic basis, or a binding that carries its own freshness, such as a #1684
  producer reference.
- Each proof also keeps one flag: whether the site's structural resolution, computed beside
  the semantic one, alone proves the same targets. It sits in the record's padding, so it
  costs no storage. The record is about 24 bytes per site either way.
- `select_direction` partitions each searched source's proofs into bound and unproven, and
  lists the searched documents. A basis's freshness is read when the answer is selected, so
  a source that a later core rebases (#1310) is judged at that core's reading.

**Gaps (`EvidenceResponse::mcp_reference_scope_gaps` in `src/store/unmeasured.rs`).**
- It reuses #1684's reference-inventory query and its settlement credit.
- It does not read region bytes: any uncovered region is a gap. It reads a document's
  leading bytes only to give a sample its line.
- It gives each gap document one cause code, taken from its selected native tuple.

**Wiring.**
- `ArchitectureCore::display_references` adds `completeness` when the
  `DisplaySelection` asks for it. MCP `trellis_references` asks through an internal store
  argument. Explore always asks. The CLI never asks.
- Path-scoped reads of revisions too large for a core add the same summary.
- `architecture::envelope_with` derives a references answer's `partial` from the summary,
  and adds `coverageIncomplete` from it.
