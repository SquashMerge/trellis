# Design: an Explore-first MCP surface (#1744)

**Status: owner-answered; under design review.** The owner answered all ten open questions
on 2026-12-17, accepting each recommendation, and section 8 records the answers. One item is
left open: how `trellis_show` fits with Combine (§3.2). No product code and no contract text
are in this change. Section 6 lists the amendments that
the slices will carry, each to be written and ratified with its slice.

## The direction (owner, 2026-12-17)

[#1744](https://github.com/SquashMerge/trellis/issues/1744): the agent-facing MCP surface
becomes `trellis_explore` plus a small set of targeted tools, in place of the 16-tool
catalog.

- **The rule.** A "tell me about X" question goes into Explore, as a target kind or an
  aspect. An operation that isn't about one entity gets its own small tool. Everything else
  is CLI.
- **Into Explore:**
  - a `workspace` kind, replacing `trellis_workspace_describe`;
  - a `metrics` aspect, replacing `trellis_metrics`;
  - a checkout-level rules verdict, replacing `trellis_rules_check`;
  - parity for `trellis_rules_for` and `trellis_rules_explain`.
- **New tool:** `trellis_search`. It subsumes `trellis_search_symbols`, and possibly
  `trellis_find_symbols`, and returns Explore-ready targets.
- **CLI only:** rules diff.
- **No multi-hop graph.** A bounded `depth` (2–3) on callers and callees comes later, and
  only if a measurement shows the need.
- **Default install:** Explore plus search. The full catalog stays an opt-in profile until a
  re-benchmark, and the rest is removed if the numbers hold.

**The evidence** is the 2026-12-17 hard2 run of the #1377 benchmark, as summarised in the
issue:

| | Full catalog | Explore only |
|---|---|---|
| Exact answers | 36/36 | 36/36 |
| Geometric-mean context | 243k | 216k |
| Default discovery | about 18.9 KB | about 1.3 KB |

Explore was much cheaper on callers (1.04× bare, against 1.77×) and references (1.68×
against 2.04×). It lost only on rules, and most of that gap is the
[#1743](https://github.com/SquashMerge/trellis/issues/1743) deadline regression.

## Where things stand (main at `toolVersion` 69)

`trellis mcp --tools` selects one of three sets
([#1597](../amendments/mcp-readonly-pilot-contract/1597-default-catalog-without-read-source.md),
[#1584](../amendments/mcp-readonly-pilot-contract/1584-explore.md)):

| Set | Tools |
|---|---|
| `default` | the 15 catalog tools other than `trellis_read_source` |
| `all` | all 16 catalog tools |
| `explore` | `trellis_explore` only |

`trellis install` writes `trellis mcp [--workspace <checkout>]`, with no `--tools`, so every
install gets `default`. In an `explore` session, rules rows already point at Explore rule
targets ([#1705](../amendments/mcp-readonly-pilot-contract/1705-explore-rule-targets.md)).

Code-mode discovery is what OpenCode's `search({namespace:"trellis"})` renders, the measure
that `tests/mcp-catalog-sdk.test.mjs` pins (18,845 and 1,302 bytes; pins 19,101 and 1,344).
Measured per tool from the checked-in envelope fixtures, with 38 bytes of fixed overhead:

| Tool | Bytes | Tool | Bytes |
|---|---:|---|---:|
| `trellis_workspace_describe` | 1,411 | `trellis_references` | 1,298 |
| `trellis_find_symbols` | 868 | `trellis_rules_check` | 1,422 |
| `trellis_search_symbols` | 975 | `trellis_rules_explain` | 2,077 |
| `trellis_declaration` | 952 | `trellis_show` | 1,025 |
| `trellis_outgoing_calls` | 1,353 | `trellis_endpoints` | 1,012 |
| `trellis_incoming_calls` | 1,425 | `trellis_rules_diff` | 1,303 |
| `trellis_call_graph` | 1,573 | `trellis_rules_for` | 741 |
| `trellis_metrics` | 1,358 | `trellis_explore` | 1,264 |

## 1. Tool mapping

| Current tool | Replacement | Reason |
|---|---|---|
| `trellis_workspace_describe` | Explore `workspace` kind, `declaration` aspect (§2.1) | "Tell me about the checkout." The checkout is one entity. |
| `trellis_find_symbols` (by `query`) | `trellis_search` with `match:"name"` (§3.1) | Finding an entity by name isn't about one entity: it's a search. Folding it into search keeps one discovery entry instead of two. |
| `trellis_find_symbols` (by `lookupKey`) | Explore, any `symbol` target | Explore already resolves exact keys and SIDs exhaustively, and returns labelled candidates on ambiguity or a miss (#1584, #1702). |
| `trellis_search_symbols` | `trellis_search` with `match:"meaning"` (§3.1) | The same ranking (#211, Decision 0018), returned as Explore targets. |
| `trellis_declaration` | Explore `symbol`, `declaration` aspect (default) | Already at parity (#1584). `includeBody` is the `source` aspect. |
| `trellis_outgoing_calls` | Explore `symbol`, `callees` aspect (default for callables) | Already at parity (#1584, #1674). |
| `trellis_incoming_calls` | Explore `symbol`, `callers` aspect (default for callables) | Already at parity, and much cheaper in the benchmark. §2.4 lists the two remaining gaps. |
| `trellis_call_graph` | Dropped. The CLI keeps `trellis query`. | Owner: no multi-hop graph for now. Hop-by-hop Explore callers beat `call_graph` (callers-001: 374k against 822k). A bounded `depth` on callers and callees comes later, only if measured. |
| `trellis_read_source` | Dropped (only in `all` today). Explore's `source` aspect covers indexed snapshot reads. | #1597: agents read files with their own reader. Explore `source` already pages a symbol or file at ≤200 lines and 16 KiB. |
| `trellis_references` (file mode) | Explore `file`, `directory`, `layer`, `app`: `references` aspect | Already at parity, with #1688 completeness in the headers (PR #1730). `paths` maps to `paths`, `prefix` to a directory target, and `app` to an app target. |
| `trellis_references` (`groupBy` directory or package) | Explore `structure` aspect on `workspace` and `directory` (§2.3) | "Tell me how this directory is structured." The CLI has no `groupBy`, and propose-rules needs it. |
| `trellis_rules_check` | Explore `workspace`, `rules` aspect (§2.1) | The checkout-level verdict. `app` becomes an app target, `paths` stays `paths`, and `status` is not carried (§2.4). |
| `trellis_rules_explain` | Explore `rule` target with `instance` (#1705) | Already at parity. Every rules row's `nextCall` is the Explore call. |
| `trellis_rules_for` | Explore `file`, `rules` aspect (governance row) | At parity for indexed files. A path that doesn't exist yet needs §2.4's prospective file (owner answer 5). |
| `trellis_rules_diff` | CLI only (`trellis rules diff`) | Owner. A diff of two pins or a patch is a review operation, not navigation. The turn-grading hook (#1375) already runs #1373's diff from the CLI. |
| `trellis_show` | A small targeted tool that takes Explore's target form (§3.2) | It changes what the user's viewer shows, so it is an operation and can't be a read-only, idempotent Explore aspect. Owner answer 2; its fit with Combine is open (§3.2). |
| `trellis_endpoints` | Explore: `workspace` (all), `app` (app filter) or `endpoint` (one route): `endpoints` aspect | `method` and `pathTemplate` are the endpoint target's literal `METHOD /template`. The unfiltered list goes to the workspace. |
| `trellis_metrics` | Explore `metrics` aspect on `workspace`, `directory`, `file`, `layer` and `app` (§2.2) | "What is complex in X." `min` and `role` stay in the CLI (`trellis metrics --rank-by`). |
| `trellis_explore` | Stays | The surface. |

The `trellis_propose_rules` MCP prompt is a prompt, not a tool, so it stays. Its text is
updated in §5.

**Inputs that don't carry over:**

| Input | Where it goes |
|---|---|
| `semanticProducerId` (calls, graph) | Dropped. Explore uses each language's default producer (#483). The CLI keeps `--semantic-producer-id`. |
| `compact` | Explore's `detail` (compact by default). Search rows are always compact. |
| describe `coverageDocuments` (#780) | CLI: a new `trellis status --coverage-documents [--language L]` (owner answer 10). It's a producer diagnosis for the user, not navigation. |
| rules check `status` | Not carried. #714 already pages deviations first, and the check header's counts say how many deviate. Add it to Explore only if a measurement shows agents paging past deviations. |
| `includeElsewhere` | Not carried. Explore lists the unproven bound-elsewhere callers instead (§2.4, owner answer 6). |
| `includeExternal` | Not carried. Explore callees keep their current behaviour and the `externalOmitted` count. |

## 2. Explore: new kinds and aspects

All new rows follow #1584's closed output (`data={resolved,candidates,sections,omitted,
page}`), #1640's compact projection by default, #1698's `detail:"full"` frame, #1639 and
#1702 lookup failures, and #1584's admission. That means one evidence admission and one
configuration capture per attempt, and only owner-published architecture cores. Each new
section pages with its own cursor (#1584) and fits its first page under the shared 65,536-byte
frame and the 24,576-byte architecture page target.

### 2.1 The `workspace` kind

- **Selector.** `{target:".", kind:"workspace"}`. Without `kind`, `.` still resolves as the
  root directory, so resolution of every existing literal is unchanged (owner answer 1).
  Any other literal with `kind:"workspace"` is a lookup miss, and the miss carries the
  candidate `{kind:"workspace",target:"."}`.
- **Identity.** `{workspace:{label:Text}}`, where the label is describe's `workspaceLabel`.
  The candidate has `path:"."` and `lookupKey:"."`.
- **Before the first snapshot.** Describe answers while the first snapshot is being built,
  and Explore can't, because a success always carries a non-null `basis`. So a workspace
  call before the first snapshot fails `index_not_ready` (retryable), and the failure adds
  describe's `indexState` and `progress`. Once a snapshot exists, every section reads it.
- **Applicability.** `declaration`, `rules`, `endpoints`, `metrics` and `structure`.
  `callers`, `callees`, `references` and `source` are `not_applicable`.
- **Default:** `declaration` only. It never waits for architecture, as describe never did.

**The `declaration` section** is describe's data as rows:

| Row tag | Row |
|---|---|
| `workspace_status` (exactly one) | `{indexState, progress, watcherDegraded, toolVersion, searchIndex}`: describe's fields, and its `SearchAvailability` |
| `language` (five, in #22 order) | describe's `LanguageStatus` |
| `app` (paged) | #1584's `AppRef` (`{identity, app}`). `app.name` or `app.manifest` is the app target's literal. |
| `no_app` (at most one) | `{fileCount}` |

- **Meta.** `meta.workspace={workspaceLabel, limits, apps:{state}}`, where `apps.state` is
  `ready`, `building`, `invalidRules` or `unavailable`, as in #851. Any state other than
  `ready` has no `app` or `no_app` rows. That's a reported state, not an omission and not a
  failure, because describe never waited for apps.
- **Compact rows.**
  - Languages keep `coverage` and `semantic.{available, freshness, documentStatus}`.
  - Apps keep `name`, `kind`, `manifest`, `roots`, `entries`, `languages` and `fileCount`.
  - `detail:"full"` gives describe's full DTOs.
- **Bounds.** One status row and five language rows are fixed. App rows page with `limit`
  (default 20, 1–50). The section page fits the 24,576-byte target.
- **Completeness.** This is an inventory, not a relation, so it has no completeness summary.
  `partial` follows describe's rule: the index isn't ready, or a selected `partial` or
  `failed` coverage count is nonzero. #1674 left describe unchanged, and so does this.
- **Paging.** Only the `app` rows page, with #1584's section cursor.
- **Freshness.** Each language's `semantic.freshness` is the worst among its covered files,
  as in describe. `catchingUp` is on the envelope.
- **Failures.** The common codes, and `index_not_ready` with progress as above. Apps never
  fail the call: their problems are the reported `apps.state`.

**The `rules` section** is the checkout-level verdict, replacing `trellis_rules_check`.

- **Rows.** `rule_instance`, `rule_test_only`, `rule_unassigned` and `rule_external_package`
  rows, exactly as `trellis_rules_check` evaluates them over the selected `paths` sources (S),
  in #714 order with deviations first. Each row's `nextCall` is the Explore rule-target call
  (#1705).
- **No per-file rows.** Unlike a directory target, the section has no per-file `governance`
  rows and no `configured_dependency` or `observed_user` rows. Those belong to file, layer
  and app targets. That keeps the checkout verdict small, and it doesn't take the per-member
  governance path that #1743 found slow on large targets.
- **Meta.** `meta.rules={rulesFile, check:CheckHeader, semanticBases}`. The header has the
  whole check's `counts`, `testCounts`, `apps` and `noApp`, before paging (#1584 frozen
  counts).
- **Bounds.** `limit` counts instances and testOnly rows per page (default 20, 1–50), as for
  every rules section. The work bound is #1584's 100,000-unit `bounded_work`.
- **Completeness.** None beyond the rules contract. Rules answers stay `partial:true` because
  their evidence is structural (#1688 leaves them unchanged). The verdict counts are whole.
- **Freshness.** Per-row least-fresh labels (#1640). Constraints use `fresh` and
  `possiblyStale` bindings only (#936).
- **Failures.**
  - `rules_not_found` when the checkout has no rules file, as check answers it.
  - `invalid_rules`, with check's located `diagnostic`.
  - `building`, with `retryAfterMs`.
  - `bounded_work`, `deadline_exceeded` and `revision_conflict`.
- **Prerequisite.** #1743 must be fixed first. The acceptance criteria in §7 include a
  latency check on the benchmark corpus.

**The `endpoints` section** is `trellis_endpoints` with no filter: `endpoint` rows for every
route, with matched and unmatched client sites (sample 5).

- **Meta.** `meta.endpoints.query` is the endpoints header, and `target` is null.
- **Paging.** Default 20, 1–50.
- **Completeness.** `partial:true` by the endpoints contract, since matches aren't proof.
- **Failures.** `building`, `invalid_rules` and `bounded_work`.
- **Paths.** `paths` keeps #1584's "either side in S" rule.

### 2.2 The `metrics` aspect

- **Applies to:**

  | Target | Population | Source |
  |---|---|---|
  | `workspace` | `scope:"revision"` | #989 |
  | `directory` | `scope:"directory"`, with the directory's source set and path | #989 |
  | `app` | `app` | #989 |
  | `file` | the file's own callables | new: the same ranked query, restricted to one document |
  | `layer` | the layer's member documents | new: the same membership the rules section uses |

  `symbol`, `endpoint` and `rule` targets are `not_applicable` (owner answer 4).
- **Input.** An optional `metric:"cognitive"|"cyclomatic"|"loc"|"parameters"`, default
  `cognitive`. It sets the order, and is accepted only when `aspects` explicitly includes
  `metrics`. Otherwise the call fails `invalid_request`. `min` and `role` stay in the CLI.
- **Default aspects.** Unchanged. Metrics is never a default, so existing answers don't grow.
- **Rows.** The tag is `metric`.
  - **Compact:** `{name, kind, role, lookupKey, path, lines, cognitive, cyclomatic, loc,
    parameters}`. `lookupKey` is the stable key, else the SID: it is an Explore `symbol`
    target. All four values are in every row, so one call answers "how complex, and how
    big".
  - **Full:** #989's declaration row (`sourceSetId, language, path, sid, range, name, kind,
    role, value`) plus the other three values.
  - **Order:** by the chosen metric, descending, then #989's tie-breakers.
- **Meta.** `meta.metrics={metricsVersion:"metrics:v1", metric, eligibleCount,
  partialFileCount}`. `detail:"full"` gives `partialFiles`, as #989 does.
- **Bounds.** `limit` 1–50, default 20. Pages fit #989's 24,576-byte target. A lone oversized
  row is allowed only up to the frame cap.
- **Completeness.** No summary yet. The section keeps #989's labels: structural
  `partial:true` and `syntaxOnly`. #1674's probes match names, and no probe yet says whether
  unmeasured source could hold a callable. That probe is follow-up work, not part of this
  design.
- **Paging.** #1584 section cursor. #989's rule stays: an `offset` above zero requires
  `expectedBasis` (`invalid_request` without it), so pages of different bases never mix.
  `offset` equal to the total is an empty last page, and past it is `range_too_large`.
- **Freshness.** Measured syntax facts, `fresh` at the admitted index. `catchingUp` is on the
  envelope.
- **Failures.**
  - `building` and `invalid_rules`, for `app` and `layer` targets, whose membership needs
    the rules capture;
  - `range_too_large`, `invalid_request` (`metric` without the aspect), `deadline_exceeded`
    and `revision_conflict`.

### 2.3 The `structure` aspect

This replaces `trellis_references` with `groupBy`. It is the module overview that
explore-checkout and propose-rules use.

- **Applies to** `workspace` and `directory`. Other kinds are `not_applicable`.
- **Rows.** The tag is `reference_group`: `{groupBy:"app"|"directory", source:GroupEnd,
  target:GroupEnd|ExternalIdentity|null, sites, production, test}`.
  - `GroupEnd={group:Text, target:{kind,target}|null}`. `group` is the #775/#837 group text,
    and `target` is the Explore selector for it. A directory group is `{kind:"directory",
    target:<path>}`. An app group is `{kind:"app", target:<name or manifest>}`. The `noApp`
    group has a null `target`.
  - Sums, the unresolved `target:null` rows and the order (largest `sites` first) are
    #775's.
- **What each target answers.**
  - **Workspace:** the app groups (#837 `package`) when the inventory has an app, then the
    directory groups at depth 1 from the root.
  - **Directory D:** the directory groups with `prefix:D` and `depth:1`, by #837's relative
    depth.
  - **Drilling down** means exploring a child directory's `structure`. That's how
    propose-rules zooms today, with `prefix` and `depth`.
- **Meta.** `meta.references.out` is the file relation's `ReferenceHeader`, with #1688's
  `completeness`. #1688 already makes every `groupBy` mode repeat the same summary, because
  groups are sums of that relation.
- **Bounds.** `limit` is rows per page (default 20, 1–50), as #775 has it, within the
  24,576-byte target.
- **Completeness.** #1688's summary for the selected source relation. `truncated` is always
  false, because paging isn't truncation.
- **Paging.** #1584 section cursor.
- **Freshness.** Group rows are sums and carry no per-row label. Sites that aren't fresh are
  counted in `completeness.unprovenSites`.
- **Failures.**
  - `invalid_rules`, when app grouping reads a rules file that check rejects. Only the
    workspace has app groups, so directory targets never need rules.
  - `building`, while the architecture core is computed.
  - `deadline_exceeded`.
  - Per #1584, a failed read fails the call. It never becomes an omission.

### 2.4 Parity: rules and callers

The standalone tools go only after Explore answers what they answered. Each slice adds parity
tests, like the existing `tests/mcp/explore_parity.rs`, at one basis.

- **`trellis_rules_explain`** is the rule target with `instance` (#1705). The parity test
  explains every instance row of a fixture check through its `nextCall` and compares the
  result with the standalone explain.
- **`trellis_rules_for`, for indexed files,** is the `governance` row of a file target's
  `rules` section. The parity test compares each fixture path's row with rules_for's item,
  with compact policy and limitations read from `meta.rules.governance`.
- **`trellis_rules_for`, for a path that doesn't exist yet,** has no Explore equivalent,
  because Explore resolves only indexed literals. The proposal is a *prospective file*:
  - With an explicit `kind:"file"`, a well-formed checkout-relative path that isn't indexed
    resolves to `{kind:"file", path, lookupKey:path, identity:{path, indexed:false}}`.
  - It answers only `rules`, with the governance row that rules_for gives. Every other aspect
    is `not_applicable`.
  - Without `kind`, such a path stays `not_found`, and the miss carries the candidate
    `{kind:"file",target:path}`.
  - rules_for's batch of 1–20 paths becomes one call per path, or a directory target.
  - Owner answer 5 accepted this.
- **`trellis_rules_check` with `app`** is the app target's `rules` section, which already
  holds the app's instances, policy and users (#1584).
- **Paging callers to the end.** #1700's pinned last page counts the whole relation, so an
  agent that pages to the end gets `complete`, but #1700 left Explore sections unchanged.
  Once Explore is the only path, its `callers` and `callees` sections adopt the same rule: a
  last section page read at `expectedBasis` counts the sites before its offset, and its
  completeness covers the whole relation. Without that, paging Explore callers can never
  prove a whole caller list, and the benchmark shows that agents grep when they don't see
  `complete`. The owner accepted this on 2026-12-17.
- **Callers bound elsewhere.** Explore leaves out `pointsElsewhere` callers by default
  (#1638) and only counts them. Impact analysis needs the ones whose binding doesn't prove
  another target. By owner answer 6, Explore lists exactly those by default, with no new
  input: the `pointsElsewhere` callers whose binding doesn't prove another target (a dispatch
  or ambiguous boundary, or a binding that isn't fresh). Only the proven ones are left out
  and counted.

### 2.5 Applicability, after this design

| Kind | declaration | callers | callees | references | rules | endpoints | source | metrics | structure |
|---|---|---|---|---|---|---|---|---|---|
| workspace | describe | — | — | — | checkout verdict | all | — | revision | apps, dirs |
| symbol | as #1584 | as #1584 | as #1584 | — | as #1584 | as #1584 | as #1584 | — | — |
| file | as #1584 | — | — | as #1584 | as #1584 | as #1584 | as #1584 | its callables | — |
| prospective file | — | — | — | — | governance only | — | — | — | — |
| directory | as #1584 | — | — | as #1584 | as #1584 | as #1584 | — | directory | child dirs |
| endpoint | as #1584 | as #1584 | as #1584 | — | as #1584 | as #1584 | as #1584 | — | — |
| layer | as #1584 | — | — | as #1584 | as #1584 | as #1584 | — | members | — |
| app | as #1584 | — | — | as #1584 | as #1584 | as #1584 | — | app | — |
| rule | — | — | — | — | as #1705 | — | — | — | — |

Defaults are unchanged for the existing kinds. The workspace defaults to `declaration`, and
a prospective file to `rules`.

**Explore's input changes:**

- Kinds add `workspace`.
- Aspects add `metrics` and `structure`.
- An optional `metric` is added.

The closed input is otherwise unchanged.

## 3. Targeted tools

### 3.1 `trellis_search`

**Input:** `{schemaVersion:1, query:string, workspace?, match?:"auto"|"name"|"meaning",
role?:"any"|"production"|"test", app?:string, limit?:UInt, offset?:UInt, expectedBasis?}`.

- `limit` is 1–50, default 10. Every input keeps its current validation, codes and messages.
- There is no `lookupKey`, because Explore resolves exact keys. There is no `compact`,
  because rows are always compact. Use Explore's `declaration` with `detail:"full"` for
  provenance.
- `offset` is accepted only with `match:"name"`. Otherwise it fails `invalid_request`.

**Matching:**

- **`name`** is W2 find exactly: a literal substring of the name or ID, case-insensitive, with
  no regex. The query is 1–256 bytes. The tiers are exact name, then name prefix, then other
  substring, with production before test within a tier. With `app`, #851's 500-name scan
  applies.
- **`meaning`** is #211 search exactly: the lexical and vector arms fused by reciprocal rank
  with Decision 0018's constants. The query is 1–1024 bytes, and `role` filters both arms
  before ranking.
- **`auto`** is the default.
  - When the query is 1–256 bytes with no whitespace (an identifier or a key fragment), the
    exact-name tier comes first, in W2 order. Then come the `meaning` hits not already
    listed, up to `limit`.
  - Otherwise it is `meaning` alone.
  - An exact name match is what an agent wants first when it types an identifier, and only
    the fused ranking finds prose. One default serves both, without the agent choosing a
    tool.
  - When the exact tier alone overflows `limit`, the page is cut, and `page.nextCall` is the
    `match:"name"` call that continues it.

**Output:** `data={match, hits:Hit[], page:{offset, nextOffset, nextCall?},
completeness?, searchIndex?, defaults?}`.

- **`Hit`** is `{kind:"symbol", target:SyntaxId, label?:StableKey, name, symbolKind, role,
  path, line, rank, matchedBy}`.
  - `kind` and `target` are exactly an Explore call's `kind` and `target`. `target` is the
    SID, which names exactly one declaration.
  - `label` is the `path::name` stable key of #1702/#1708: readable, also an Explore target,
    and possibly shared with other declarations.
  - `matchedBy` is a non-empty subset of `name`, `lexical` and `vector`, in that order.
  - Values that every row shares go once in `defaults`, by #1672's section rule.
- **`completeness`** is present only for `match:"name"` (below).
- **`searchIndex`** is present for `meaning` and `auto`. It is the compact #211 status
  (`state`, `declarations`, `embedded`, `unavailableReason`), which says when an answer was
  lexical only.
- **Advertised.** The default output envelope names `hits`, `page`, `completeness` and
  `searchIndex` (#1698's trimmed rule).
- **Other kinds.** Search returns symbols only. The `kind` field keeps the form ready for
  other kinds (owner answer 7).

**Other rules:**

- **Bounds.**
  - The longest fitting hit prefix within the 65,536-byte frame (#715's fit). Compact rows are
    about 150–200 bytes, so 50 fit easily.
  - The request is at most 16 KiB, with the common deadline.
  - The vector arm's candidate depth is Decision 0018's.
- **Completeness (`name` only).**
  - #1674's find probe: documents whose unmeasured source could hold a matching name, and the
    syntax-ID rule. The summary is `{status, truncated, gapDocuments, gaps, limits:
    ["procMacros"], note}`.
  - `status` is `complete` exactly when nothing was cut, `gapDocuments` is 0, and the answer
    covers the whole set: it starts at offset 0, or is a last page read at `expectedBasis`
    (#1700's rule).
  - `meaning` and `auto` have no summary. A ranking never proves absence. They keep #211's
    labels.
- **Paging.** #1700, for `name` only: `page.nextOffset`, a `nextCall` with `offset` and the
  answer's basis when it fits the request cap, an empty last page at the end, and
  `range_too_large` past it. `meaning` and `auto` are a single ranked page. A ranking depends
  on whether the model is resident, so offsets across calls would not be stable.
- **Freshness.** Hits are syntax facts of the admitted basis, and `catchingUp` is on the
  envelope. `searchIndex.embedded` against `declarations` says how much of the head the
  vector arm saw.
- **Failures.**
  - The common codes;
  - `invalid_request`: a query out of range for its mode, `offset` without `name`, or a bad
    `role` or `match`;
  - `range_too_large`;
  - `not_found` for an unknown `app`;
  - `building`, `invalid_rules` and `bounded_work` with `app`, as #851 and #1278 have them;
  - `index_not_ready`, `revision_conflict` and `deadline_exceeded`.
- **Discovery.** At most 1,024 code-mode bytes, against 975 and 868 for the two tools it
  replaces. The description is at most 256 bytes.

### 3.2 `trellis_show`, retargeted

**Input:** `{schemaVersion:1, target, kind?:"symbol"|"file", view?:"sequence"|"class"|"source",
line?, workspace?, expectedBasis?}`.

- `target` resolves exactly as Explore resolves it. That includes candidates on ambiguity and
  #1639/#1702 misses.
- A symbol shows its `sequence` (the default) or `class` view. A file shows `source` at
  `line`.
- The outcome and side effect are #818's.

Taking Explore's target form means a search hit or an Explore answer can go straight to the
viewer. Dropping the `symbolId`/`lookupKey`/`path` selector unions makes the entry about
700 bytes smaller (a target of 768).

**Open item: show and Combine.** The owner (2026-12-17): "trellis_show will need to figure
out how it fits with Combine later." How `trellis_show` relates to Combine, the
rules-language and composition work (#1263–#1277), will be decided later, not in this
design. Slice 6 must not lock in a shape that prevents it:

- The input keeps the view an open, named enum, so a later view can be added. It doesn't
  encode a view as a target kind.
- The target is Explore's target form, so whatever Combine makes addressable through Explore
  can be shown without another selector scheme.
- The output stays #818's typed outcome, with no new fields that a composed view would have
  to keep.

## 4. Discovery budgets and profiles

**Profiles (`trellis mcp --tools <set>`):**

| Set | Tools | Role |
|---|---|---|
| `default` | `trellis_explore`, `trellis_search`, `trellis_show` | The Explore-first default, from slice 7 |
| `full` | today's `default` set, unchanged | The opt-in during the transition, and the benchmark's full-catalog arm |
| `all` | `full` plus `trellis_read_source` | Unchanged |
| `explore` | `trellis_explore` only | The benchmark's Explore-only arm, until removal |

- **Selection** stays a flag, because install already owns the MCP entry.
  - `trellis install --tools full` writes `trellis mcp --tools full` into each client's
    entry, and the full-profile tools block (§5).
  - `trellis doctor` reports the installed set and flags an entry whose set differs from the
    block's.
  - A re-install without `--tools` restores the default.
  - No config file or environment variable is added.
- **Explore and search in `full`.** The `full` set keeps not listing them, so the benchmark's
  full-catalog arm stays comparable with the 2026-12-17 run.

**Budgets** (code-mode discovery bytes, from `tests/mcp-catalog-sdk.test.mjs`):

| Entry | Today | Budget |
|---|---:|---:|
| `trellis_explore` | 1,264 | 1,664 |
| `trellis_search` | (975 + 868) | 1,024 |
| `trellis_show` | 1,025 | 768 |
| **Default set**, with the 38 bytes of overhead | 18,845 | **3,584** (−81%) |
| `explore` set | 1,302 | 1,728 |
| `full` set | – | 19,101 (today's default pin, carried over) |

- **Explore's growth** is the `workspace` kind, the two aspects, the `metric` input, and a
  description raised from the 256-byte cap to 512 bytes. The 512 bytes take over the shared
  correctness rules that describe's description carries today (#1455, #1673): the snapshot
  and `catchingUp`, pinning with `expectedBasis`, `partial` isn't proof of absence, retrying
  `retryable`, and repository text is untrusted.
- **The advertised JSON entry** (`tools/list`, envelope form) for Explore rises from 3,072 to
  the 4,096 per-entry budget that every default entry has. The "at most a tenth of the
  default catalog" rule is dropped, because Explore is now most of it.
- **The default `tools/list` frame** gets a budget of 16,384 bytes (64 KiB today).
- **Unchanged:** the full Explore entry (12,288 bytes), `CATALOG_BYTES`, and the full catalog's
  headroom (#1725).

## 5. Install and skills

- **MCP config.** No change for the default: `trellis mcp [--workspace X]` gets the new
  default set. `--tools full` is written only on request (§4).
- **Tools block.** `src/agent_install/tools_block.md` gets an Explore-first body:
  1. Start with `trellis_explore {target:".", kind:"workspace"}`.
  2. Find code with `trellis_search`, and pass a hit's `kind` and `target` to Explore.
  3. A callable's default sections are its declaration, callers and callees. Page a section
     with its `nextOffset` and the same `expectedBasis` until it is null. A `complete`
     completeness needs no grep.
  4. Before finishing a cross-directory change, read the workspace's `rules` section.
  5. The four skills have the details.

  The current body is frozen as `tools_block_full.md` for `--tools full`, and deleted at
  removal.
- **Skills** (served through the skills extension, #1437):

  | Skill | Rewrite |
  |---|---|
  | explore-checkout | the workspace `declaration`, then `trellis_search`, then symbol sections hop by hop, then workspace and directory `structure`, and `endpoints` |
  | impact-analysis | `trellis_search` or a direct Explore target, then `callers` paged to the end at one basis (§2.4), then file `references` (`in` view), then the file's and workspace's `rules`, with rule targets through `nextCall` |
  | evidence-freshness | Explore's `basis` and section labels, and the workspace `language` rows in place of describe's |
  | propose-rules | the workspace `declaration` for apps, then `structure` to zoom by directory target, then directory or file `references` for exceptions, then the workspace `rules` and rule targets to test a draft |

  The summary block's pointer line (#1371) names the CLI: "`trellis rules check` checks a
  change against it". It's the same in every profile.
- **The test.** `skills_name_only_default_catalog_tools` (#1597) becomes per profile. The
  current skill files move, frozen, to `skills/full/`, and only `full` and `all` sessions
  serve them. Each profile's skills name only that profile's tools.
- **Other text that names tools:**
  - the events extension's descriptions and the event prompt (#1456, #1463), which today name
    `trellis_workspace_describe` and `trellis_rules_check`;
  - the `trellis_propose_rules` prompt;
  - the architecture answers' `nextCall` hints.

  In a `default` session, each of these names the Explore call, as #1705 already does in
  `explore` sessions. In `full`, they stay as they are.

## 6. Contract amendments needed

All of these go under `docs/amendments/mcp-readonly-pilot-contract/` unless noted. Each one
is written with its slice.

1. **`1744-explore-workspace-target`** (slice 1). The `workspace` kind: selector, identity,
   applicability, defaults, the `declaration`, `rules` and `endpoints` sections, and
   `index_not_ready` with progress.
   - Amends #1584 (input, resolution table, applicability, rows and meta), #1639/#1705
     (lookup misses), and W1 describe.
2. **`1744-explore-metrics`** (slice 2). The `metrics` aspect, the `metric` input, and the
   file and layer populations.
   - Amends #1584 and #989, and [metrics.md](../metrics.md)'s population text.
3. **`1744-explore-structure`** (slice 3). The `structure` aspect and `reference_group` rows.
   - Amends #1584, #775, #837 and #1688 (headers on grouped rows).
4. **`1744-explore-parity`** (slice 4).
   - The prospective file, amending #1584 resolution and #1376 rules_for.
   - Explore call sections' pinned last page, amending #1700 and #1674.
   - Unproven bound-elsewhere callers, amending #1638 for Explore.
5. **`1744-trellis-search`** (slice 5). The new tool: input, matching, output, completeness
   and paging.
   - Amends W2, #211, #715, #1674's find labels and #1702.
6. **`1744-show-targets`** (slice 6). Show takes Explore's target form. It leaves the
   relation to Combine open (§3.2).
   - Amends #818.
7. **`1744-tool-profiles`** (slice 7).
   - The new `default` set, and the renamed `full`.
   - The catalog and discovery budgets of §4.
   - Explore's description and entry budget.
   - Amends #1597 (tool catalog), #1584 (session selection), #1590, #1682, #1684 (full
     Explore entry), #1725 and #1673 (describe's shared rules).
8. **`1744-usage-text`** (slice 7). Profile-specific usage text: the tools block, the skills,
   the events and event prompt texts, the proposal prompt, `nextCall` hints and the summary
   pointer.
   - Amends #1437, #1456, #1463, #1371 and #769.
   - It also updates `docs/agent-install.md`, which isn't a contract.
9. **`1744-remove-legacy-catalog`** (slice 9, after the gate).
   - Removes the `full`, `all` and `explore` sets and the 15 replaced tools (every catalog
     tool but `trellis_show`, read_source included).
   - Supersedes the tool-catalog sections W1–W5, #40, #129's tools, #851's endpoints, #989's
     tool, #1373/#1376's tools, and the per-tool #1590/#1673 entries.
   - The CLI contracts are unchanged.

Each amendment that changes the catalog states its `toolVersion` under the once-per-batch
rule.

## 7. Slices

Main stays shippable after every slice. Slices 1–6 are additive and change nothing for
`default` or `all` sessions. Slice 7 flips the default, with `full` as the opt-in.

| # | Slice | Acceptance |
|---|---|---|
| 0 | **Prerequisites** (their own issues): #1743, the Explore deadline regression; #1688 (PR #1730); and #1740, completeness mirrored into `page` (moved to 0.3 by owner answer 8, needed before slice 8) | The #1743 repro calls answer within the deadline on the bench corpus. #1688 completeness is in Explore's reference headers. #1740 lands before the re-benchmark. |
| 1 | **`workspace` kind:** `declaration`, `rules` and `endpoints` | Parity at one basis: `declaration` against describe's data (status, languages, apps in all four states); `rules` against unfiltered `trellis_rules_check` (rows, header counts, #714 order, pages, `nextCall`); `endpoints` against unfiltered `trellis_endpoints`. `index_not_ready` carries progress before the first snapshot. On the hard2 corpus, the workspace `rules` call is no slower than `trellis_rules_check` (median of 5). Explore discovery is re-pinned. Amendment 1 is ratified. |
| 2 | **`metrics` aspect** | Parity with `trellis_metrics` for `revision`, `directory` and `app` scopes and each of the four metrics. File and layer populations equal the filtered revision ranking. `metric` without the aspect, and an unpinned offset, fail `invalid_request`. Amendment 2. |
| 3 | **`structure` aspect** | The workspace rows equal `groupBy:"package"` and then `groupBy:"directory", depth:1`. A directory's rows equal `prefix` with `depth:1`. Every row end's `target` resolves in Explore. The completeness equals #1688's for the same relation. Amendment 3. |
| 4 | **Parity:** prospective files, pinned last pages and unproven callers bound elsewhere | rules_for parity for indexed and prospective paths. Every fixture instance's `nextCall` equals the standalone explain. A pinned last callers or callees page is `complete` exactly when the standalone pinned last page is. Explore callers list the unproven `pointsElsewhere` callers and count only the proven ones as omitted. Amendment 4. |
| 5 | **`trellis_search`**, listed in `explore` sessions | `name` equals `find_symbols` and `meaning` equals `search_symbols`: same hits, ranks and labels at one basis. `auto` puts the exact-name tier first. Every hit's `{kind,target}` and `label` resolve in Explore (round trip). `name` paging and pinned completeness follow #1700. Discovery is at most 1,024 bytes. Amendment 5. |
| 6 | **`trellis_show` retargeted**, in `explore` sessions | The same outcomes as #818 for symbol and source views, resolved as Explore resolves. Discovery is at most 768 bytes. The shape keeps §3.2's Combine constraints. Amendment 6. |
| 7 | **The flip:** `default` becomes Explore, search and show; the old default becomes `full`; the usage text is profile-specific | Install plan tests for the default and `--tools full`. Doctor reports the set. The per-profile skills test. Discovery pins as §4. An installed-binary MCP smoke on both profiles (release dogfood). Amendments 7 and 8. |
| 8 | **The re-benchmark gate** | hard2, 12 questions × 3 trials, with the arms bare, `full`, `default` and (for continuity) `explore`. It passes when `default` is exact on at least as many as `full` and at least 35/36; its geometric-mean context is at most `full`'s; no category is separated worse than `full` (stratified permutation, p < 0.05); and Explore has no `deadline_exceeded`. The owner reviews the result before slice 9. |
| 9 | **Removal** | The legacy tools leave MCP, and the CLI keeps their operations. The `full`, `all` and `explore` sets, the frozen skills and the frozen tools block are deleted. The tests that pinned the removed tools are rewritten against Explore and search. Amendment 9. |

Slices 1–4 are independent of each other once slice 0 lands, and slice 5 is independent of
them all. Slice 7 needs 1–6. Slice 8 needs 7, and slice 9 needs the owner's reading of 8.

## 8. Owner answers (2026-12-17)

The owner accepted every recommendation of the first draft (PR #1751), and both behaviour
changes it proposed. This section records the answers. The sections above already follow
them.

1. **The workspace selector** is `{target:".", kind:"workspace"}`. `target` stays required,
   and `.` without a kind stays the root directory, so no existing resolution changes.
2. **`trellis_show`** stays as a targeted tool, retargeted to Explore's target form (§3.2),
   in the default profile. How it fits with Combine (#1263–#1277) is left open and decided
   later. The show slice must not lock in a shape that prevents it (§3.2).
3. **Grouped references** are the Explore `structure` aspect, not CLI only.
4. **Metrics** take an optional `metric`, default `cognitive`, with all four values in every
   row. `min` and `role` stay in the CLI. There are no symbol targets for now.
5. **Prospective files.** With an explicit `kind:"file"`, a well-formed path that isn't
   indexed resolves as a prospective file that answers only `rules` (governance).
6. **Callers bound elsewhere.** There is no new input. Explore lists the `pointsElsewhere`
   callers whose binding doesn't prove another target, and leaves out only the proven ones.
7. **Search scope** is symbols only for now.
8. **The re-benchmark gate** is §7 slice 8's criteria: no loss of exact answers, a
   geometric mean at or below `full`'s, no separated category regression, and no Explore
   deadline failures. #1740 moves to 0.3 and lands before the run (slice 0).
9. **After removal,** the `full` and `explore` sets are removed too, leaving one set. The
   CLI keeps every operation.
10. **Describe's `coverageDocuments`** moves to the CLI as `trellis status
    --coverage-documents [--language L]`.

**The two behaviour changes,** also accepted:

- Explore `callers` and `callees` sections reach `complete` under #1700's last-page rule. A
  last section page read at `expectedBasis` counts the whole relation (§2.4).
- A `workspace` call made before the first snapshot exists fails `index_not_ready`, with
  describe's `indexState` and `progress` (§2.1).

**Still open:** how `trellis_show` relates to Combine (§3.2).
