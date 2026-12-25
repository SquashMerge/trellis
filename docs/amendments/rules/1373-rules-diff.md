# Amendment (#1373): the rules diff between two revisions

- **Issue:** [#1373](https://github.com/SquashMerge/trellis/issues/1373)
- **Owner ruling:** v1 compares two retained pins of one checkout's index, under one policy: the live `.trellis/rules.toml` on both sides. A base older than retention fails with the typed `revision_conflict` or `pin_expired`, and there is no new retention hold. Comparing against another checkout (`--base-workspace`) is a separate follow-up (owner, 2026-12-01; recorded on [#1373](https://github.com/SquashMerge/trellis/issues/1373))
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-01 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-01 rulings on #1373.
- **Amends:** [CLI JSON](../../rules.md#cli-json), [Check and explain data](../../rules.md#check-and-explain-data), [One computation per revision](../../architecture-view.md#one-computation-per-revision-556)

The rules diff answers "what did this change do to the architecture?". It compares the
production rule instances of two revisions of one checkout, each evaluated exactly as
`trellis rules check` evaluates it.

## Inputs

There are two pins of the checkout's index: `base` (required) and the later revision (the
admitted head by default). The pin is the usual complete `{indexGeneration,indexRevision}`
pair, written `GENERATION:REVISION` on the CLI. Both sides are evaluated under the
checkout's current `.trellis/rules.toml`, read once. A pin does not identify rules bytes,
so a rules edit is not a difference the diff reports. The base must still be retained:
the head, plus any revision superseded less than 15 minutes ago, plus the holds of
[Decision 0006](../../semantic-evidence/decisions/0006-revision-retention-and-index-gc.md).
A released revision, a revision of another generation or a revision the index never
published fails as any stale pin does: `revision_conflict` or `pin_expired`. It never falls
back to another revision, and no partial result is returned. Optional source `paths`
globs select the same sources on both sides. A missing rules file is `rules_not_found`,
and an invalid one is the located `invalid_rules`.
*Amended by [#1459: the rules diff against another worktree](1459-base-workspace.md): `--base-workspace` takes the base from another worktree's head, each side under its own rules file.*
*Amended by [#1376: a rules check of a proposed change](1376-proposed-diff.md): `--patch` (MCP `patch`) compares the head with the head plus a git-format patch, evaluated in memory.*

```sh
trellis rules diff --format json --workspace /absolute/checkout --base GENERATION:REVISION [--pin GENERATION:REVISION] [--path GLOB]...
```

The command prints the whole answer. It fails ("architecture deviations introduced")
when `new` is not empty, and succeeds otherwise. Unconfirmed changes never fail it.

## Identity

A `$layers` or `$external` instance is identified by its rule, its source
`{language,path}` and its destination: a module's `{language,path}`, an external
package's `{language,package,standardLibrary}`, or none for an unresolved row. This is the
portable exception key, so a change of source set or module SID is not a change. A
declaration-rule instance is identified by its rule, source `{language,path}` and
declaration SID. Renames are not detected: a moved file's deviations are fixed under the
old path and new under the new one.
*Amended by [#1266: access rules](1266-access-rules.md): an access-rule instance is a pair, identified as `$layers` is.*
*Amended by [#1267: `unassigned = "forbid"` makes unassigned production files deviations](1267-unassigned-forbid.md): a `$unassigned` instance is identified by its rule, its source and a null destination.*
*Amended by [#1273: `[[centralize]]` and endpoint destinations](1273-centralize.md): a resource instance is identified by its rule, source and endpoint destination.*
*Amended by [#1269: the Rust dependency-declaration policy](1269-dependency-declarations.md): a Cargo dependency declaration is a pair from its member's crate root to its package.*
*Amended by [#1908: a declaration rule's instances pair across worktrees](1908-declarations-across-worktrees.md): across two worktrees a declaration is identified by its place in the file, not by its SID.*

## Classification

Only production instances are compared, since test-only rows never fail a check. An
identity *deviates* on a side when its status there is `deviates` and it is not excepted.

- **new:** it deviates at the later revision and not at the base.
- **fixed:** it deviates at the base and not at the later revision.
- **unchanged:** it deviates on both sides. Both reference counts are given.
- **exceptions:** an excepted identity present on one side only: `unmatched` when it is at
  the base only (the exception may be stale), `matched` when it is at the later revision
  only.

A deviation that appears or disappears is `new` or `fixed` only when the other side's
evidence for its source file is at least as good as the side's that has it. Otherwise it
is **unconfirmed**, with `direction` `appeared` or `disappeared` and every reason that
applies:

- `unknown`: the identity is `unknown` on the other side (a declaration constraint that no
  fresh binding settles there).
- `partialFile`: the source or the destination module is in the other side's
  `partialFiles`.
- `unknownRise`: the source file has more first-party unknown references on the other
  side. This is the ratchet's per-pair rule (#1140).
- `semanticEvidence`: the instance may rest on semantic evidence, because a listed site is
  a `semanticBinding` or `typeRelationship`, or because not every site is listed (each side
  lists up to 50 per pair). The source document's producer standing is also lower on the
  other side. Standings are ordered `none` < `projected` (an older basis) < `partial` <
  `complete`. A source that is not on the other side at all is not compared, so a removed
  file's deviations are fixed.

Missing evidence therefore never makes a deviation look fixed, and a producer catching up
never makes one look new.
*Amended by [#1267: `unassigned = "forbid"` makes unassigned production files deviations](1267-unassigned-forbid.md): a `$unassigned` instance rests on no evidence, so it is new or fixed unconditionally, never unconfirmed.*
*Amended by [#1273: `[[centralize]]` and endpoint destinations](1273-centralize.md): a resource change is judged on its source and every co-owner, and never on semantic evidence.*
*Amended by [#1269: the Rust dependency-declaration policy](1269-dependency-declarations.md): a Cargo dependency declaration follows from the manifests, so it is new or fixed when its member's manifest is proved on both sides, and unconfirmed otherwise.*

## Answer

The CLI payload, and the MCP `data`, is exactly:

```text
{rulesDiffVersion:"rules-diff:v1",indexGeneration,indexRevision,base:Basis,
 rulesFile:ConfigDescriptor,evidenceTier:"syntax"|"mixed",
 counts:{new,fixed,unconfirmed,unchanged,exceptions:UInt},
 unknownReferences:{base:Unknowns,head:Unknowns},
 partialFiles:{base:UInt,head:UInt},
 new:Change[],unconfirmed:Change[],fixed:Change[],exceptions:Change[],
 unknownBySource:{source:{language,path},base:UInt,head:UInt}[],
 unchanged:Change[],limitations:string[]}
Unknowns = {all:UInt,firstParty:UInt}
Change = {rule,source:{language,path},destination:{language,path}|
            {kind:"externalPackage",language,package,standardLibrary}|null,
          sid:SyntaxId|null,sourceLayer:string|null,destinationLayer:string|null,
          base:Side|null,head:Side|null,direction?:"appeared"|"disappeared"|"matched"|"unmatched",
          reasons:("unknown"|"partialFile"|"unknownRise"|"semanticEvidence")[],
          sample:{path,lines:Range|null,spelling:string|null}|null,
          nextCall?:{tool:"trellis_rules_explain",arguments}}
Side = {status:"conforms"|"deviates"|"unknown",excepted:boolean,referenceCount:UInt}
```

- `indexGeneration` and `indexRevision` are the later revision's.
- `evidenceTier` is `mixed` when either side's evaluation cites a semantic binding or type
  relationship.
- `unknownReferences` sums the reference counts of each side's unexcepted production
  `unknown` instances. `all` counts every such instance; `firstParty` leaves out
  external-package destinations, as the ratchet counts them.
- `unknownBySource` lists the source files whose first-party unknown count differs.
- `sample` is the first listed site of the side that has the instance.
- A change carries a `nextCall` when its explain call is valid; otherwise it is absent. A
  valid call explains the instance at that side's pin. An identity that
  `trellis_rules_explain` cannot take, such as a native path with `:`, leaves the change
  reported with no `nextCall`, as a check instance's hint is left out (#769). A base pin can
  be released later, and then the call fails as any stale pin does.
  *Amended by [#1744: usage text for Explore, search and show](../mcp-readonly-pilot-contract/1744-usage-text.md): the call is `trellis_explore` on the rule, and only an instance at a checkout's current head has one.*
- Every array is sorted by source path, language, rule, destination and SID, so the same two
  revisions and rules file always give the same answer.
- Before the evidence conditions split off `unconfirmed`, the identities of `new`, `fixed`
  and `unchanged` are exactly the deviating sets of the two `rules check` answers, compared.
*Amended by [#1459: the rules diff against another worktree](1459-base-workspace.md): across worktrees the answer adds `baseWorkspace`, and each hint names its side's worktree.*
*Amended by [#1376: a rules check of a proposed change](1376-proposed-diff.md): a proposal's answer adds `proposal`, names the live rules file, and gives hints only for the head's instances.*

## Computation and limits

The daemon takes each side's core from the checkout's Architecture owner and evaluates it
as `rules check` does, with up to 50 evidence entries per pair. Both evaluations are
whole-revision and use the existing bounds: snapshot admission, the rules work allowance,
and `bounded_work`. A base older than the head is requested from the owner, as a page's
older revision is. The owner builds it after the head and keeps it beside the head's core,
in the second of its two places, which is unchanged. Until then the answer is the #798
`building` failure: never partial, and retried by the CLI within its wait. A later revision
that is not the head is computed in the request, as a `rules check --pin` is. Each core
records every document's producer standing for this comparison. The CLI's reply keeps the
64 MiB bound of the other architecture reads.
*Amended by [#1376: a rules check of a proposed change](1376-proposed-diff.md): the owner builds a proposal's core in one digest-keyed slot, answering `building` until then.*

*Amends [One computation per revision](../../architecture-view.md#one-computation-per-revision-556):*
the owner's older place also serves a rules diff's base.
