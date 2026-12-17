# Design: an Explore-first MCP surface (#1744)

**Status: owner-answered; under design review.** The owner answered all ten questions of
the first draft on 2026-12-17, accepting each recommendation (section 9 records the answers).
This revision answers Prime's design HOLD at `db23916c`:

- pure profiles and a preview set (§4);
- a simpler `trellis_search` with no auto-to-name hand-off (§3.1);
- filter parity, or named narrowings (§1.1);
- `structure` that keeps the `groupBy` guarantees (§2.3);
- completeness pinned for every new answer (§2.6);
- an exact removal gate (§7).

Two things are still open:

- **Five narrowings** that drop a selection the old tools had need the owner's approval
  (§8).
- **How `trellis_show` fits with Combine** is decided later (§3.2).

No product code and no contract text are in this change. Section 6 lists the amendments, each
written and ratified with its slice.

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
- **New tool:** `trellis_search`, which subsumes `trellis_search_symbols` and
  `trellis_find_symbols` and returns Explore-ready targets.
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

Code-mode discovery is what OpenCode's `search({namespace:"trellis"})` renders.
`tests/mcp-catalog-sdk.test.mjs` pins it at 18,845 and 1,302 bytes (pins 19,101 and 1,344).
Measured per tool from the checked-in envelope fixtures, with the renderer's fixed 38 bytes:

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

| Current tool | MCP replacement | CLI after removal | Reason |
|---|---|---|---|
| `workspace_describe` | Explore `workspace`, `declaration` section (§2.1) | `trellis status`, plus a new `--coverage-documents` flag (slice 1) | The checkout is one entity. |
| `find_symbols` (`query`) | `trellis_search` with `match:"name"` (§3.1) | `trellis symbols --search` | Finding by name is a search, not about one entity. |
| `find_symbols` (`lookupKey`) | Explore `symbol` | – | Explore resolves exact keys exhaustively, with labelled candidates (#1584, #1702). |
| `search_symbols` | `trellis_search` with `match:"meaning"` | – (MCP only today too) | The same #211 ranking, returned as Explore targets. |
| `declaration` | Explore `symbol`, `declaration`; `includeBody` becomes `source` | – | Already at parity (#1584). |
| `outgoing_calls` | Explore `symbol`, `callees` | `trellis query` | At parity (#1584, #1674). |
| `incoming_calls` | Explore `symbol`, `callers` | – | At parity, apart from §2.4's two changes. |
| `call_graph` | Dropped | `trellis query --seed` | Owner: no multi-hop graph. Hop-by-hop callers beat `call_graph` (callers-001: 374k against 822k). |
| `read_source` (`all` only) | Dropped. Explore `source` reads the snapshot by section offset. | – | #1597: agents read files themselves. **Lost:** a read of an arbitrary pinned line range that checks `expectedContentHash`. |
| `references` (file mode) | Explore `references` on `file`, `directory`, `layer` and `app` | `trellis references --path` | At parity, apart from §1.1's app-union narrowing. |
| `references` (`groupBy`) | Explore `structure` (§2.3) | – | The CLI has no `groupBy`. `structure` keeps #775, #837 and #908. |
| `rules_check` | Explore `workspace` `rules`; with `app`, the app target's `rules` (§2.4) | `trellis rules check` | The checkout verdict. **Not carried:** `status` (#714 already lists deviations first). |
| `rules_explain` | Explore `rule` target with `instance` (#1705) | – | At parity. |
| `rules_for` | Explore `file` `rules` (governance), including a prospective file (§2.4) | `trellis rules for` | At parity. The batch of 1–20 paths becomes one call per path. |
| `rules_diff` | Dropped (owner) | `trellis rules diff` | A review operation. The #1375 turn-grading hook already runs #1373's diff from the CLI. |
| `show` | `trellis_show`, retargeted (§3.2) | – | An operation on the user's viewer, so it can't be a read-only Explore aspect. Its fit with Combine is open. |
| `endpoints` | Explore `endpoints` on `workspace`, `app` and `endpoint` | – | §1.1 names the filters this narrows. |
| `metrics` | Explore `metrics` (§2.2) | `trellis metrics --rank-by` | **Not carried:** `min` and `role`, which stay in the CLI. |
| `explore` | Stays | – | The surface. |

The `trellis_propose_rules` MCP prompt stays. Its text changes per profile (§5).

**Dropped inputs, accepted by Prime's review:**

- `semanticProducerId`. Explore uses each language's default producer (#483), and
  `trellis query` keeps `--semantic-producer-id`.
- `compact`. Explore uses `detail`, and search rows are always compact.
- rules check `status`.
- `includeExternal`. Explore callees keep their `externalOmitted` count.
- `includeElsewhere`. §2.4 replaces it.

### 1.1 Filter parity

Classic filters combine freely. An Explore call names one target and one source scope.

- **M** is the resolved target's member set.
- **S** is the documents that `paths` selects.
- A relation's sources are M∩S. Destinations are never filtered.

| Classic selection | Explore spelling | Kept? |
|---|---|---|
| references `prefix:P` | a `directory` target P, or `paths:["P/**"]` on any target | Kept. |
| references `app:A ∩ prefix:P ∩ paths:G` | the app target A, with `paths` globs written under P | Kept. `paths` is a union of globs, so the caller writes the intersection into each glob. |
| references inbound | Explore `in` view: S→M, including unresolved sites in M (#1688) | Kept, and Explore-only. |
| `app` naming every app with that name | an app target resolves **one** app; a shared name returns candidates, picked by manifest | **Narrowed** (§8 N1). |
| `rules_check(app:A)` | the app target's `rules` section, whose checker rows become exactly check's #784 bucket for A (§2.4) | Kept from slice 4. |
| `rules_check(paths:G)` | the workspace `rules` section with `paths:G` | Kept. |
| `endpoints(app:A)` | the app target's `endpoints` section: a row with either end in A, keeping every opposite-side witness | Kept, apart from N1. |
| `endpoints(method, pathTemplate)` (single-endpoint form) | an `endpoint` target `"METHOD /template"` | **Narrowed** (§8 N2). A duplicated route returns candidates (one call each). A `clientOnly`-only text resolves as an endpoint of that text. A missing route is `not_found` with suggestions, not an empty success. |
| `endpoints(method)` or `endpoints(pathTemplate)` alone | none | **Narrowed** (§8 N2). Use the workspace or app `endpoints` list. |
| find `lookupKey` with `app` | an Explore `symbol` target, then check `path` | **Narrowed** (§8 N3). A key is already specific, and candidates carry paths. |
| metrics `scope:"directory"` with a `sourceSetId` | a `directory` target, over every source set | **Narrowed** (§8 N4). There is one source set per checkout today. |

## 2. Explore: new kinds and aspects

All new rows follow these existing rules:

- #1584's closed output (`data={resolved,candidates,sections,omitted,page}`), its admission
  (one evidence admission and one configuration capture per attempt, published cores only)
  and its independent section cursors;
- #1640's compact rows by default, and #1698's `detail:"full"` frame;
- the #1639 and #1702 lookup failures;
- #1584's rule that a failed attempted read fails the call. It never becomes an omission.

### 2.1 The `workspace` kind

- **Selector:** `{target:".", kind:"workspace"}` (owner answer 1). Without `kind`, `.` stays
  the root directory. Any other literal with `kind:"workspace"` is a miss, carrying the
  candidate `{kind:"workspace",target:"."}`.
- **Identity:** `{workspace:{label:Text}}`. The candidate has `path:"."` and
  `lookupKey:"."`.
- **Before the first snapshot** (owner ruling): a workspace call fails `index_not_ready`
  (retryable), with describe's `indexState` and `progress` added to the failure.
- **Applicability:** `declaration` (the default), `rules`, `endpoints`, `metrics` and
  `structure`.

**The `declaration` section.** Describe's data, as rows.

| Row tag | Row |
|---|---|
| `workspace_status` (exactly one) | `{indexState, progress, watcherDegraded, toolVersion, searchIndex}`, from describe |
| `language` (five, #22 order) | describe's `LanguageStatus` |
| `app` (paged) | #1584's `AppRef`. `app.manifest`, else the authored `app.name`, is the app target's literal. |
| `no_app` (at most one) | `{fileCount}` |

- **Meta:** `meta.workspace={workspaceLabel, limits, apps:{state}}`.
  - `apps.state` is `ready`, `building`, `invalidRules` or `unavailable` (#851).
  - Any state but `ready` has no `app` or `no_app` rows. That's a reported state, not a
    failure: describe never waited for apps.
- **Compact rows:**
  - languages keep `coverage` and `semantic.{available,freshness,documentStatus}`;
  - apps keep `name`, `kind`, `manifest`, `roots`, `entries`, `languages` and `fileCount`.
- **Bounds:** the status and language rows are fixed. Apps page with `limit` (default 20,
  1–50) inside 24,576 bytes.
- **Failures:** the common codes and `index_not_ready`.
- **`paths`:** does not apply. Describe has no source scope.

**The `rules` section.** The checkout-level verdict.

- **Rows:** `rule_instance`, `rule_test_only`, `rule_unassigned` and
  `rule_external_package`.
  - They are exactly `trellis_rules_check(paths)`'s rows, in #714 order.
  - Each row's `nextCall` is the Explore rule-target call (#1705).
  - There are no per-file `governance`, `configured_dependency` or `observed_user` rows.
    Those belong to file, layer and app targets.
- **Meta:** `meta.rules={rulesFile, check:CheckHeader, semanticBases}`, with the whole
  check's counts (#932).
- **Bounds:** `limit` counts instances per page (default 20, 1–50). The work bound is
  `bounded_work`.
- **Failures:** `rules_not_found`, `invalid_rules` (with a located `diagnostic`),
  `building`, `bounded_work`, `deadline_exceeded` and `revision_conflict`.
- **Needs:** #1743 fixed first.

**The `endpoints` section.** Unfiltered `trellis_endpoints`.

- **Rows:** every `matched`, `serverOnly` and `clientOnly` row, in #851 order, with 5
  sampled sites per row.
- **`paths`:** a row is kept when its handler or any client site is in S, and it keeps all
  of its sites.
- **Meta:** `meta.endpoints.query` is #851's header (`extracted`, `limitations`).
- **Bounds:** default 20, 1–50.
- **Failures:** `building`, `invalid_rules` and `bounded_work`.

### 2.2 The `metrics` aspect

- **Population:** measured callables in M∩S.

  | Target | M | #989 equivalent |
  |---|---|---|
  | `workspace` | every native document | `scope:"revision"` |
  | `directory` D | the documents under D, in any source set | `scope:"directory"` (N4) |
  | `app` A | A's member documents | `app` (one app, N1) |
  | `file` F | F | new |
  | `layer` L | L's member documents | new |

  `symbol`, `endpoint` and `rule` targets are `not_applicable` (owner answer 4).
- **Input:** `metric:"cognitive"|"cyclomatic"|"loc"|"parameters"`, default `cognitive`
  (owner answer 4). It is accepted only when `aspects` names `metrics`; otherwise the call
  fails `invalid_request`.
- **Rows:** tagged `metric`.
  - **Compact:** `{name, kind, role, lookupKey, path, lines, cognitive, cyclomatic, loc,
    parameters}`. `lookupKey` is the stable key, else the SID, and is a `symbol` target.
  - **Full:** #989's row plus the other three values.
  - **Order:** the chosen metric, descending, then #989's tie-breakers.
- **Meta:** `meta.metrics={metricsVersion:"metrics:v1", metric, eligibleCount,
  partialFileCount}`.
  - `eligibleCount` counts M∩S's eligible callables.
  - `partialFileCount` counts M∩S's partial files. `detail:"full"` lists `partialFiles`, over
    the same scope.
- **Bounds:** `limit` 1–50, default 20, inside #989's 24,576-byte fit.
- **Paging:**
  - A section offset above 0 needs `expectedBasis` (#989), or the call fails
    `invalid_request`.
  - `offset` equal to the total is an empty last page. Past the total is `range_too_large`.
  - For `app` and `layer` targets, #989's rules-change caveat carries over: the basis pins
    code, not rules, so a rules edit restarts the scan at offset 0. The server doesn't
    detect it.
- **Failures:**
  - `building` and `invalid_rules`, for app and layer targets;
  - `range_too_large`, `invalid_request`, `deadline_exceeded` and `revision_conflict`.

### 2.3 The `structure` aspect

It replaces `trellis_references` with `groupBy`, and keeps #775, #837 and #908.

- **Applies to:** `workspace`, `directory`, `layer` and `app`.
- **Relation:** the outbound reference sites of the sources in M∩S (#1688's outbound
  relation). Destinations are never filtered.
  - The workspace has every native document as M.
  - A directory D has the documents under D (#837 `prefix`).
- **Input:** an optional `depth` (1–32, default 1), accepted only when `aspects` names
  `structure`.
  - It counts #837 segments below a directory target, and below the root for the other
    kinds.
  - A depth past every path gives #775's whole-directory groups.
- **Two views, always both, in this order:**
  1. the **app view**, #837 `package` grouping: by app, with `noApp` always present as its
     own group, even with no app inventory;
  2. the **directory view**, #775/#837 `directory` grouping at `depth`.

  Each view is the same set of sites, grouped differently. The two views are never summed
  together.
- **Rows:** tagged `reference_group`, as `{view:"app"|"directory", source:GroupEnd,
  target:GroupEnd|ExternalIdentity|null, sites, production, test}`.
  - **`GroupEnd={group:Text, target:{kind,target}|null}`:**
    - `group` is the #775/#837 text.
    - A directory group's `target` is `{kind:"directory", target:<path>}`.
    - A detected app's `target` is its **manifest path**, which is unique even when names
      repeat. An authored app's is its name.
    - `noApp` has a null `target`.
  - Unresolved sites are rows with `target:null`. Self groups and external groups are rows
    like any other.
  - Each view's rows are in #775's order: `sites` descending, then source bytes, then
    target.
- **Meta:** `meta.structure`.
  - `views:[{view, depth|null, total}]` gives each view's row total.
  - `externalPackages` gives the #908 descriptors of the external targets on this page,
    each charged to the first row that needs it.
  - `meta.references.out` is the relation's `ReferenceHeader`, with #1688's one
    `completeness`.
- **Paging:**
  - One section cursor runs over the app view's rows, then the directory view's.
  - `limit` (default 20, 1–50) is rows per page, inside 24,576 bytes.
  - A page may cross from one view to the other.
- **Failures:**
  - `invalid_rules`, when check rejects the rules file. The app view reads the rules
    capture as #837 does, so every `structure` section can fail this way.
  - `building`, while the app assignment's core is computed.
  - `deadline_exceeded`.
- **What this narrows:** the app view of an app target is that one app (N1). Nothing else is
  lost. Package with `prefix` is a directory target's app view, and an explicit depth is
  `depth`.

### 2.4 Parity: rules, prospective files and callers

**`trellis_rules_explain`** is the rule target with `instance` (#1705).

**`trellis_rules_check(app:A)`.** From slice 4, the app target's checker rows (instances,
testOnly and unassigned) are exactly the rows that `rules_check(app:A)` keeps:

- A's #784 bucket, which can attribute an instance by its destination;
- external packages leave `rule_unassigned`, as check has them;
- `paths` still selects sources.

The meta keeps the whole check's `counts`, `testCounts`, `apps` and `noApp`. The app's own
governance, configured dependencies and users stay as #1584 has them. Layer targets keep
M∩S, since check has no layer filter.

**`trellis_rules_for`, indexed file:** the file's `rules` section `governance` row.

**`trellis_rules_for`, prospective file** (owner answer 5):

- **Resolution.** With an explicit `kind:"file"`, a literal that isn't an indexed path
  resolves as a prospective file only if it passes #1376's path validator. That validator
  allows at most 4,096 bytes, and no glob (`*`, `?`), no empty, `.` or `..` segment, no
  leading `/`, no backslash and no NUL. Any other such literal fails `invalid_request`,
  naming `target`.
  - Identity: `{path, indexed:false}`.
  - Without `kind`, the literal stays `not_found`, with the candidate
    `{kind:"file",target:path}`.
- **Answer.** Only `rules`, with one `governance` row.
  - It is evaluated as rules_for evaluates it: from the live rules file, the path, and the
    head's `Cargo.toml` manifests (#1569).
  - It reads no source and no architecture core, so it never answers `building`.
  - Every other aspect is `not_applicable`.
  - A path outside `paths` gives an empty, total-zero section (#1584).
- **Failures:** `rules_not_found`, `invalid_rules`, `bounded_work` and `invalid_request`.
- **`trellis_show`** never resolves a prospective file.

**Callers and callees reach `complete` on a pinned last page** (owner ruling):

- #1700's rule applies to Explore's `callers` and `callees` sections. A last section page
  (`nextOffset` null) at an offset above 0, read at `expectedBasis`, recounts the **scoped,
  kept** relation in the same scan. That relation is:
  - for callers, the sources in S after the #724 exclusion and the exclusion below;
  - for callees, the owner's calls.
- The recount includes earlier pages' unproven sites, and the whole scope's `gapDocuments`
  and `gaps`.
- A page cut by `limit` or by bytes always has a `nextOffset`, so it is never a terminal
  `complete`.

**Callers bound elsewhere** (owner answer 6):

- **Which callers are left out.** A `pointsElsewhere` caller is left out only when #1674's
  existing proof holds: a **fresh** direct or external binding to exactly one other target,
  with no residual, ambiguity or dispatch. That's the same predicate under which #1674
  already says a caller "is not a site". The #724 `boundElsewhereOmitted` is unchanged.
- **Which are listed.** Every other `pointsElsewhere` caller is listed, with its
  `bindingMatch`, and counted once in `unprovenSites`, as a listed row.
  `pointsElsewhereOmitted` counts only the proven ones.
- **The test oracle.** This changes which rows are eligible, so the standalone tool is not
  the oracle. The test enumerates the new relation independently: name matches, minus #724,
  minus proven-elsewhere. It compares rows, counts and the pinned-last-page recount, with
  positive and negative fixtures:
  - stale, `possiblyStale`, dispatch, ambiguous and residual bindings;
  - fresh bindings elsewhere.

### 2.5 Applicability, after this design

| Kind | declaration | callers | callees | references | rules | endpoints | source | metrics | structure |
|---|---|---|---|---|---|---|---|---|---|
| workspace | describe | — | — | — | checkout verdict | all | — | M∩S | both views |
| symbol | #1584 | #1584 + §2.4 | #1584 + §2.4 | — | #1584 | #1584 | #1584 | — | — |
| file | #1584 | — | — | #1584 | #1584 | #1584 | #1584 | M∩S | — |
| prospective file | — | — | — | — | governance | — | — | — | — |
| directory | #1584 | — | — | #1584 | #1584 | #1584 | — | M∩S | both views |
| endpoint | #1584 | #1584 | #1584 | — | #1584 | #1584 | #1584 | — | — |
| layer | #1584 | — | — | #1584 | #1584 | #1584 | — | M∩S | both views |
| app | #1584 | — | — | #1584 | #784 bucket (§2.4) | #1584 | — | M∩S | both views |
| rule | — | — | — | — | #1705 | — | — | — | — |

Defaults are unchanged for the existing kinds. The workspace defaults to `declaration`, and
a prospective file to `rules`.

**Explore's input** adds:

- kind `workspace`;
- aspects `metrics` and `structure`;
- optional `metric` and `depth`, each valid only with its aspect.

### 2.6 Completeness and labels, per new answer

| Answer | Completeness | `partial` | Freshness |
|---|---|---|---|
| workspace `declaration` | None. It's an inventory, not a relation. | describe's rule (not ready, or a nonzero partial or failed coverage count) | Each language's worst `semantic.freshness`. `catchingUp` on the envelope. |
| workspace `rules` | None. #1688 leaves rules unchanged, and the check counts are whole. | always `true` (structural) | Per row, least-fresh (#1640). Constraints only from `fresh` or `possiblyStale` bindings (#936). |
| `endpoints` (any target) | None | always `true` (matches aren't proof) | Structural, at the admitted index. |
| `metrics` | None. No probe yet says whether unmeasured source could hold a callable; that's follow-up work. | always `true`, with `syntaxOnly` (#989) | Measured syntax facts. |
| `structure` | #1688's one summary for M∩S's outbound relation, the same on every page and in both views. `truncated` is always false, since paging isn't truncation. | the summary's `status` (#1688) | Sums have no per-row label. Unfresh sites are in `unprovenSites`. |
| prospective `rules` | None. Nothing is sampled. | `false`, as rules_for | Live rules file. |
| callers and callees, pinned last page | #1674 and #1700, over the scoped, kept relation (§2.4) | the summary's `status` | unchanged |
| `trellis_search` `name` | #1674's find probe, as a summary (§3.1) | the summary's `status` | Syntax facts. |
| `trellis_search` `meaning` and `auto` | None. A ranking never proves absence. | #211 and #715's whole-scope rule | `searchIndex` says what the vector arm saw. |

No new answer copies a header from a broader relation. Each header describes the relation
its own section reports.

## 3. Targeted tools

### 3.1 `trellis_search`

**Input:** `{schemaVersion:1, query, workspace?, match?:"auto"|"name"|"meaning",
role?:"any"|"production"|"test", app?:string, limit?:UInt, expectedBasis?}`.

- **No `offset`:** search has no cursor in any mode, as W2 and #211 have none.
- **No `lookupKey`:** Explore resolves exact keys.
- **No `compact`:** rows are always compact.
- **`limit`:** 1–50, default 10 in every mode. W2's default was 20. Parity tests compare equal
  explicit limits.
- **`role`:** applies to `meaning` and `auto`. With `match:"name"` it fails
  `invalid_request`, because W2 has no role filter.

**Modes:**

- **`name` is W2 exactly.**
  - The query is 1–256 bytes: a literal substring of the name or ID, compared with ASCII
    `lower` and `instr`.
  - Tiers run exact, then prefix, then substring, with production before test within each
    tier.
  - It fetches one extra row to detect a cut.
  - With `app`, #851's 500-name scan applies, and a full scan makes the answer `truncated`
    with reason `limit`.
  - Hits, order, truncation and labels equal `trellis_find_symbols` with the same query,
    `app` and `limit`.
- **`meaning` is #211 exactly.**
  - The query is 1–1024 bytes.
  - The lexical and vector arms are fused by Decision 0018.
  - `role` and `app` filter both arms before ranking.
  - Hits equal `trellis_search_symbols` with the same arguments.
- **`auto`** (the default):
  - **A query of 1–256 bytes with no whitespace.** The page starts with the **exact-name
    tier**:
    - the declarations whose ASCII case-folded name equals the case-folded query (W2's
      tier 1);
    - selected by `app` exactly as W2 selects them, 500-name scan included;
    - then filtered by `role`;
    - in W2's order, so mixed-role ties put production first.

    It takes at most `limit` of them. The `meaning` hits not already listed fill the rest of
    the page.
  - **Any other query** is `meaning` alone.
  - **No hand-off.**
    - `data.exactNameMore` is `true` exactly when exact-tier rows were left out, by `limit`
      or by bytes.
    - The note then says to ask `match:"name"` for all name matches.
    - An `auto` answer has no `nextCall` and no cursor, so it never resumes a population it
      didn't page.

**Output:** `data={match, hits, completeness?, searchIndex?, exactNameMore?, defaults?}`.

- **`Hit`:** `{kind:"symbol", target:SyntaxId, label?:StableKey, name, symbolKind, role,
  path, line, rank, matchedBy}`.
  - **`target`** is the exact round trip: Explore resolves it to exactly this declaration.
  - **`label`** is #1702/#1708's `path::name`. Explore may resolve it to candidates that
    include `target`.
  - **`matchedBy`** is a non-empty subset of `name`, `lexical` and `vector`, in that order.
  - **`defaults`:** values shared by every row are written once, by #1672's section rule.
- **`completeness`** appears for `name` only.
  - It is `{status, truncated, gapDocuments, gaps (at most 3), limits:["procMacros"],
    note}`, built from #1674's find probe: documents whose unmeasured source could hold a
    matching name, plus the syntax-ID rule.
  - `status` is `complete` exactly when `truncated` is false and `gapDocuments` is 0.
  - A full 500-name app scan is `truncated`, so it is never `complete`.
- **`searchIndex`** appears for `meaning` and `auto`: the compact #211 status (`state`,
  `declarations`, `embedded`, `unavailableReason`).
- **`exactNameMore`** appears for `auto` when the query took the exact tier.
- **Bounds.**
  - The longest fitting hit prefix within the 65,536-byte frame (#715's fit).
  - When not even one hit fits, `hits` is `[]`, `truncated:true` and the reason is
    `response_bytes`. For `name`, `status` is `partial`.
  - The request is at most 16 KiB.
- **Failures:**
  - the common codes;
  - `invalid_request`: a query out of range for its mode, `role` with `name`, or a bad
    `match`;
  - `not_found`, for an unknown `app`;
  - `building`, `invalid_rules` and `bounded_work`, with `app` (#851, #1278);
  - `index_not_ready`, `revision_conflict` and `deadline_exceeded`.
- **Discovery:** the entry is at most 1,024 code-mode bytes. The description is at most 256
  bytes.
- **Tests:**
  - the `name` and `meaning` parity above;
  - mixed-role exact ties in `auto`;
  - app scans of exactly 500 and 501 names;
  - a byte clip of the exact tier, and of the first hit;
  - `exactNameMore` at exactly `limit` exact rows (false) and at `limit+1` (true);
  - a label shared by two declarations: Explore returns candidates that contain `target`;
  - every hit's `target` round-trips through Explore.

### 3.2 `trellis_show`, retargeted

`trellis_show` has a **profile-dependent contract** (§4). The `full` and `all` profiles keep
#818's classic input, checks and dispatch unchanged. The preview and new default profiles get
the retargeted form.

- **Input:** `{schemaVersion:1, target, kind?:"symbol"|"file", view?:"sequence"|"class"|
  "source", line?, workspace?, expectedBasis?}`.
  - `view` is a named, versioned enum that is independent of `kind`. A later view is added
    to the enum, never encoded as a kind.
  - A `symbol` defaults to `sequence`, and also takes `class`. A `file` takes `source`, and
    needs `line`.
- **Resolution** is Explore's, for indexed symbols and files only. It never resolves a
  prospective file.
- **Checks** (#818's, in order):
  1. the stale pin;
  2. existence;
  3. the view's bounds, through the browser's own reads.
- **Side effect** (#818's): a target that passes is recorded only at the final successful
  send decision.
- **Misses and ambiguity** keep #818's typed outcomes, with Explore's guidance added:
  - A lookup miss is the outcome `not_found`, plus `data.candidates` (Explore's labelled
    candidates, when there are any).
  - An ambiguous literal is the outcome `invalid`, with the candidates in `data.candidates`.
  - Both stay successful answers, and record nothing.
- **Discovery:** the entry is at most 896 bytes. Prime's prototype with the current envelope
  measured 874, against 1,025 for the classic entry. That saves about 150 bytes, not the
  700 the first draft claimed.

**Open item: show and Combine.** The owner (2026-12-17): "trellis_show will need to figure
out how it fits with Combine later." How `trellis_show` relates to Combine, the
rules-language and composition work (#1263–#1277), is decided later, not here. Slice 6 must
not lock in a shape that prevents it:

- the view stays an extensible enum, separate from the target kind;
- the target is Explore's target form, so anything Combine makes addressable through Explore
  can be shown;
- the outcome stays #818's, with only `candidates` added.

## 4. Profiles and budgets

**Exact list-and-call membership** (a connection lists and accepts the same set):

| Set | Slices 1–4 | Slices 5–6 | From slice 7 (the flip) | After slice 9 |
|---|---|---|---|---|
| `default` | the 15 classic tools | the same | `trellis_explore`, `trellis_search`, retargeted `trellis_show` | the same (the only set) |
| `full` | – | – | the 15 classic tools, classic show | removed |
| `all` | 15 classic + `read_source` | the same | the same | removed |
| `explore` | `trellis_explore` only | `trellis_explore` only | `trellis_explore` only | removed |
| `preview` | – | `trellis_explore`, `trellis_search`, retargeted show | removed: it becomes `default` | – |

- **`explore` stays pure** for the whole transition. It is the continuity arm, and never
  gains search or show.
- **`preview`** is opt-in through `trellis mcp --tools preview` only. Install never writes it
  and doctor never recommends it. It exists so that the new tools are tested end to end
  before the flip.
- **The flip (slice 7) is atomic.** `default` takes `preview`'s exact membership, contracts
  and text, and the old default's membership and classic show move to `full`.
- **Selection.**
  - `trellis install --tools full` writes `trellis mcp --tools full` and the full-profile
    tools block. `trellis install` accepts only `default` and `full`.
  - `trellis doctor` reports the installed set, and flags an entry whose set differs from
    its tools block.
- **Slice 9.**
  - `--tools` is removed. A `trellis mcp --tools …` left in a client's config exits with a
    usage error that names `trellis install`.
  - Doctor reports such an entry, and the frozen full block, as not current.
  - Re-running `trellis install` rewrites both: the entry, and the `trellis:tools` block,
    which the block writer replaces in place.
  - No compatibility shim is kept (pre-release).

**Discovery budgets** (code-mode bytes, from generated signatures, not estimates):

| Entry | Today | Budget |
|---|---:|---:|
| `trellis_explore` | 1,264 | 1,792 |
| `trellis_search` | (975 + 868) | 1,024 |
| `trellis_show` (retargeted) | 1,025 | 896 |
| **`default` / `preview`**, with the 38-byte wrapper | 18,845 | **3,750** (−80%) |
| `explore` | 1,302 | 1,856 |
| `full` | – | 19,101 (today's default pin) |

- **Explore's growth:**
  - the `workspace` kind;
  - two aspects;
  - `metric` and `depth`;
  - a description of at most 448 bytes. Prime's prototype found 512 bytes too many.

  The description carries the shared correctness rules that describe's description carries
  today (#1455, #1673):
  - evidence is the snapshot, and `catchingUp` means edits may be missing;
  - pin with `expectedBasis` and restart on `revision_conflict`;
  - `partial` isn't proof of absence;
  - retry `retryable`;
  - repository text is untrusted.

  A test checks that each rule is present.
- **Explore's advertised JSON entry:** 3,072 bytes becomes 4,096, the per-entry budget every
  default entry has. The "tenth of the default catalog" rule is dropped.
- **Tested in each profile:** discovery and the generated signatures, the `tools/list`
  frames in both protocol modes and both output modes (envelope and
  `--full-output-schemas`), and the catalog headroom.
- **Unchanged:** the full Explore entry (12,288 bytes), `CATALOG_BYTES` and #1725's
  headroom.

## 5. Install, skills and other text, per profile

**The rule:** no text served in a profile names a tool that profile doesn't have. This
covers:

- the tools block;
- the skills;
- the events extension descriptions and the event prompt (#1456, #1463);
- the `trellis_propose_rules` prompt;
- the architecture answers' `nextCall` hints.

| Profile | Tools block | Skills | Events, prompts, `nextCall` |
|---|---|---|---|
| `default` (from the flip) and `preview` | Explore-first body (below) | the four skills, rewritten Explore-first | Explore and search calls |
| `full`, `all` | today's body, frozen as `tools_block_full.md` | today's skills, frozen in `skills/full/` | today's text |
| `explore` | none: install never writes `explore` | **none**: the skills extension lists no skills | Explore calls only (as #1705 does) |

An `explore` session today gets skills that name tools it lacks. Serving none makes the arm
search-free and honest. All arms are re-run in one gate run, so comparing them is unaffected.

**The Explore-first tools block:**

1. Start with `trellis_explore {target:".", kind:"workspace"}`.
2. Find code with `trellis_search`, and pass a hit's `kind` and `target` to Explore.
3. A callable's default sections are declaration, callers and callees. Page a section with
   its `nextOffset` and the same `expectedBasis`; `complete` needs no grep.
4. Before finishing a cross-directory change, read the workspace's `rules` section.
5. The four skills have the details.

**The skills:**

| Skill | Rewrite |
|---|---|
| explore-checkout | workspace `declaration`, then `trellis_search`, then symbol sections hop by hop, then `structure`, then `endpoints` |
| impact-analysis | search or a direct target, then `callers` paged to a pinned last page, then the file's `references` (`in`), then file and workspace `rules`, through rule-target `nextCall` |
| evidence-freshness | Explore's `basis` and section labels, and the workspace `language` rows |
| propose-rules | workspace `declaration` (apps), then `structure` with `depth`, then directory or file `references` for exceptions, then workspace `rules` and rule targets to test a draft |

- **The summary block's pointer line** (#1371) names the CLI in every profile: "`trellis
  rules check` checks a change against it".
- **Tests in each of the four profiles:**
  - the installed MCP config;
  - the tools block;
  - doctor;
  - a scan of every served text for tool names against the profile's set.

## 6. Contract amendments

All go under `docs/amendments/mcp-readonly-pilot-contract/` unless noted. Each one is written
with its slice, and gets its one-line pointer at each rule it supersedes when it is ratified.

| # | Amendment | Slice | Supersedes or amends (each gets a pointer) |
|---|---|---|---|
| 1 | `1744-explore-workspace-target` | 1 | #1584 input, resolution table, applicability, rows and meta; #1639 and #1705 lookup misses; W1 describe data; #780 `coverageDocuments` (moved to the CLI) |
| 2 | `1744-explore-metrics` | 2 | #1584; #989 population and selectors (Explore spellings, N4); [metrics.md](../metrics.md) population text |
| 3 | `1744-explore-structure` | 3 | #1584; #775 and #837 groups, depth and order; #908 per-page descriptors; #1688 header on grouped rows |
| 4 | `1744-explore-parity` | 4 | #1584 resolution (prospective file) and app-target rules rows (#784 bucket); the #1376 rules_for path validator (`1376-rules-for`); #1700 and #1674 (Explore pinned last page); #1638 for Explore (the elsewhere predicate) |
| 5 | `1744-trellis-search` | 5 | W2 find; #211 search; #715 compact find and search; #1674 find labels; #1702 candidate labels; #851's `app` on find and search |
| 6 | `1744-show-targets` | 6 | #818, for the `preview` and default profiles only (Combine stays open) |
| 7 | `1744-tool-profiles` | 7 | #1597 tool catalog and sets; #1584 session selection; #1590, #1682 and #1698 advertised envelopes; #1684 full Explore entry; #1725 frames; #1673 describe's shared rules, moved to Explore |
| 8 | `1744-usage-text` | 7 | #1437 skills; #1456 events; #1463 event prompt; #1371 summary pointer; #769 and #1705 `nextCall` hint selection. It also updates `docs/agent-install.md`. |
| 9 | `1744-remove-legacy-catalog` | 9 | W1–W5; #40 call graph; #129's tool sections; #775/#837 tool text; #851 endpoints tool and `app` arguments; #989 tool; #1373 rules diff tool; #1376 rules_for tool (`1376-rules-for`) and its proposed-diff input (`1376-proposed-diff`); the per-tool #1590/#1673/#1698 entries; the `full`, `all`, `explore` and `--tools` text. The CLI contracts are unchanged. |

Each catalog-changing amendment states its `toolVersion` under the once-per-batch rule.

## 7. Slices

Main stays shippable after every slice. Slices 1–6 change nothing for `default`, `all` or
`explore` sessions, apart from Explore's new kinds and aspects, which every Explore-listing
set gets. Slice 7 flips the default, with `full` as the opt-in.

| # | Slice | Needs | Acceptance |
|---|---|---|---|
| 0 | **Prerequisites,** their own issues: #1743 (Explore deadlines), #1688 (PR #1730) and #1740 (completeness in `page`, moved to 0.3) | – | #1743's repro calls answer within the deadline on the bench corpus. #1688 is merged. #1740 is merged before slice 8. |
| 1 | **`workspace` kind** (`declaration`, `rules`, `endpoints`), and `trellis status --coverage-documents [--language L]` | #1743 | Parity at one basis: `declaration` against describe (status, languages, apps in all four states); `rules` against `rules_check` with and without `paths` (rows, header counts, #714 order, pages, `nextCall`); `endpoints` against unfiltered `trellis_endpoints`, with duplicate routes and `clientOnly`. `index_not_ready` carries progress. The CLI flag lists #780's documents and reasons. On the hard2 corpus, workspace `rules` is no slower than `rules_check` (median of 5). Amendment 1. |
| 2 | **`metrics`** | – | Parity with `trellis_metrics`: revision, directory and app, each metric, with and without `paths` (M∩S, counts and partial files). File and layer populations equal the filtered revision ranking. `metric` without the aspect, and an unpinned offset, fail `invalid_request`. Amendment 2. |
| 3 | **`structure`** | #1688 | App-view rows equal `groupBy:"package"`, and directory-view rows equal `groupBy:"directory"` with the same prefix and depth, at one basis, for workspace, directory, app and layer M. Fixtures cover: unresolved, external and self groups; repeated app names (manifest targets); a page that crosses views; #908 descriptors per page; the destination set unfiltered; equal per-view totals; one completeness. Amendment 3. |
| 4 | **Parity:** app-target rules, prospective files, pinned last pages, elsewhere predicate | – | `rules_check(app)` parity, with destination-attributed instances and overlapping `paths`. Prospective files: malformed paths, missing and invalid rules, a cold architecture core (no `building`), a valid unindexed path, `paths` exclusion. Pinned-last-page and elsewhere relations against an independent enumeration (§2.4). References: unfiltered destinations, S→M inbound with unresolved sites in M, and the native-to-producer page hand-off at one pin. Amendment 4. |
| 5 | **`trellis_search`**, in `preview` only | – | §3.1's tests. Amendment 5. |
| 6 | **`trellis_show` retargeted**, in `preview` only; classic in `full` and `all` | – | #818's outcomes and side effect for both contracts. Candidates on `not_found` and `invalid`. A prospective file is never shown. Discovery at most 896 bytes. §3.2's Combine constraints. Amendment 6. |
| 7 | **The flip** (§4), the per-profile text (§5), `install --tools full`, doctor | 1–6 | §4 and §5's per-profile tests in all four profiles. Discovery and frame pins. An installed-binary MCP smoke on `default` and `full` (release dogfood). Amendments 7 and 8. |
| 8 | **The removal gate** | 7, #1740 | Below. |
| 9 | **Removal** (§4) | 8 and the owner's review | The removed tools' MCP tests are rewritten against Explore and search, or deleted with the operation, as §1 lists. Install repairs leftover `--tools` entries and frozen blocks. Amendment 9. |

**The removal gate (slice 8).** The owner-approved numerical bar is unchanged.

- **Setup:** one hard2 run, 12 questions × 3 trials, with arms `bare`, `full`, `default` and
  `explore`. Every arm uses the same corpus commit, runner, model, client and settings.
- **It passes only when all of these hold:**
  - `default` is exact on at least as many as `full`, and on at least 35/36;
  - its geometric-mean context is at most `full`'s;
  - no category is worse than `full` with stratified permutation p < 0.05;
  - there is no `deadline_exceeded` from any Explore call in the `default` or `explore`
    arms.
- **The report** gives every arm's exact count, geometric mean and per-category ratios and
  p-values. It lists every deadline failure, and every failed or excluded trial with its
  reason.
- **The gate is the benchmark and the named acceptance together.** Slices 1–7's parity and
  contract acceptance gate the operations hard2 doesn't exercise: metrics, `structure`,
  prospective rules, `name` search and show. The benchmark is not evidence for those.
- **The owner reviews** the report before slice 9 starts.

## 8. Narrowings for the owner's approval

Prime's review requires that every selection the old tools had is either kept or explicitly
approved as dropped. These five are dropped. Each has a recommendation to approve.

- **N1. The same-named-apps union.** Classic `app:"web"` selects every app named `web`.
  Explore's app target resolves one app, and a shared name returns candidates.
  - Affects references, rules check, endpoints, metrics and find/search.
  - Search's `app` keeps the union, because it is a filter, not a target.
  - *Recommend approve:* a duplicate app name is rare, the candidates name each manifest, and
    a union would break Explore's one-target resolution.
- **N2. Endpoint filters.**
  - `method`-only and `pathTemplate`-only filtering go.
  - The single-endpoint form's combined rows for a duplicated `METHOD /template` become one
    Explore call per candidate.
  - An absent route becomes `not_found` with suggestions, not an empty success.
  - *Recommend approve:* the workspace and app lists cover browsing, and an endpoint target's
    `callers` pages every site rather than sampling 50.
- **N3. Find by `lookupKey` with `app`.** *Recommend approve:* a key is already specific, and
  the candidates show each path.
- **N4. Metrics by `sourceSetId`.** Explore's directory spans source sets. *Recommend
  approve:* there is one source set per checkout today.
- **N5. `trellis_read_source`'s pinned line ranges with `expectedContentHash`.**
  - Explore `source` pages a file from a section offset.
  - *Recommend approve:* #1597 already moved it out of the default, and agents read files
    with their own reader.

## 9. Owner answers (2026-12-17)

The owner accepted every recommendation of the first draft (PR #1751), and both behaviour
changes it proposed. The sections above follow them.

1. **The workspace selector** is `{target:".", kind:"workspace"}`. `.` without a kind stays
   the root directory.
2. **`trellis_show`** stays a targeted tool, retargeted (§3.2), in the default profile. How
   it fits with Combine (#1263–#1277) is decided later, and slice 6 must not prevent it.
3. **Grouped references** are the Explore `structure` aspect.
4. **Metrics** take an optional `metric` (default `cognitive`), with all four values in every
   row. `min` and `role` stay in the CLI. There are no symbol targets for now.
5. **Prospective files.** With an explicit `kind:"file"`, a valid unindexed path answers
   governance-only `rules`.
6. **Callers bound elsewhere.** There is no new input. Only proven ones are left out
   (§2.4).
7. **Search scope** is symbols only for now.
8. **The re-benchmark gate** is §7's numerical bar. #1740 moves to 0.3 and lands before the
   run.
9. **After removal,** one set remains. The CLI keeps the operations listed in §1.
10. **Describe's `coverageDocuments`** moves to `trellis status --coverage-documents
    [--language L]`, in slice 1.

**The two behaviour changes, also accepted:**

- Explore callers and callees reach `complete` under #1700's last-page rule (§2.4).
- A workspace call before the first snapshot fails `index_not_ready` with progress (§2.1).

**Still open:**

- how `trellis_show` relates to Combine (§3.2);
- the approval of narrowings N1–N5 (§8).

Prime's review accepted the simplifications in §1: rules diff to the CLI, no multi-hop MCP
graph, and the dropped producer selection, check `status` and external enumeration.
