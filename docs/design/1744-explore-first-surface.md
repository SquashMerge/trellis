# Design: an Explore-first MCP surface (#1744)

**Status: owner-answered, narrowings approved; under design review.** The owner answered all
ten questions of the first draft on 2026-12-17, accepting each recommendation, and the same
day approved narrowings N1–N7 as a set (sections 8 and 9 record both).
This revision answers Prime's second HOLD, at `9fc30917`:

- `meaning` search keeps the classic filter order;
- a saturated exact-name scan says so;
- every lost selection is named (N1–N7);
- duplicate endpoints are reachable;
- each rollout stage is self-consistent;
- discovery stays within 3,584 bytes.

One thing is still open: **how `trellis_show` fits with Combine**, which is decided later
(§3.2).

No product code and no contract text are in this change. Section 6 lists the amendments, each
written and ratified with its slice.

**Changed by the owner on 2026-12-24** ([ruling](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8052241351)).
Slices 7 to 9 below read differently now, and the ruling wins:

- **Slice 7:** Explore, `trellis_search` and the retargeted `trellis_show` become the only tool
  set. There is no `full` set, no `install --tools full`, and no frozen copy of the old text.
- **Slice 9,** the removal, follows right after slice 7 in its own PR. It waits for neither the
  benchmark nor a review of its report.
- **Slice 8,** the benchmark, runs on the new set before 0.3 is released. Its arm with the old
  tools uses a build from before the removal. If the new set does worse, Explore gets fixed.
- A loss beyond N1 to N7 (section 8) needs the owner's approval before the removal.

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
| `read_source` (`all` only) | Dropped. Explore `source` reads the snapshot by section offset. | – | #1597: agents read files themselves. **Lost** (N5): a read of an arbitrary pinned line range that checks `expectedContentHash`. |
| `references` (file mode) | Explore `references` on `file`, `directory`, `layer` and `app` | `trellis references --path` | At parity, apart from N1, N6 and N7 (§8). |
| `references` (`groupBy`) | Explore `structure` (§2.3) | – | The CLI has no `groupBy`. `structure` keeps #775, #837 and #908. |
| `rules_check` | Explore `workspace` `rules`; with `app`, the app target's `rules` (§2.4) | `trellis rules check` | The checkout verdict. **Not carried:** `status` (#714 already lists deviations first). |
| `rules_explain` | Explore `rule` target with `instance` (#1705) | – | At parity. |
| `rules_for` | Explore `file` `rules` (governance), including a prospective file (§2.4) | `trellis rules for` | At parity. The batch of 1–20 paths becomes one call per path. |
| `rules_diff` | Dropped (owner) | `trellis rules diff` | A review operation. The #1375 turn-grading hook already runs #1373's diff from the CLI. |
| `show` | `trellis_show`, retargeted (§3.2) | – | An operation on the user's viewer, so it can't be a read-only Explore aspect. Its fit with Combine is open. |
| `endpoints` | Explore `endpoints` on `workspace`, `app` and `endpoint`; duplicates through `instance` (§2.4) | – | N1 and N2 (§8). |
| `metrics` | Explore `metrics` (§2.2) | `trellis metrics --rank-by` | **Not carried:** `min` and `role`, which stay in the CLI. |
| `explore` | Stays | – | The surface. |

The `trellis_propose_rules` MCP prompt stays. Its text changes per profile (§5).

**Dropped inputs, accepted by Prime's review:**

- `semanticProducerId`. Explore uses each language's default producer (#483), and
  `trellis query` keeps `--semantic-producer-id`.
- `compact`. Explore uses `detail`, and search rows are always compact.
- rules check `status`.
- `includeExternal`. Explore callees always name external calls, in both forms.
- `includeElsewhere`. §2.4 replaces it.

### 1.1 Filter parity

Classic filters combine freely. An Explore call names one target and one source scope.

- **M** is the resolved target's member set.
- **S** is the documents that `paths` selects.
- A relation's sources are M∩S. Destinations are never filtered.

What can't be spelled is a named narrowing in §8. The table points at it.

| Classic selection | Explore spelling | Kept? |
|---|---|---|
| references `prefix:P` | a `directory` target P | Kept, except where P has no indexed file (N7). |
| references `prefix:P` combined with `app` or `paths` | the app target (or workspace) with `paths` globs written under P | **N6.** The caller composes each glob, and a P with glob metacharacters can't be spelled. |
| references inbound | Explore `in` view: S→M, including unresolved sites in M (#1688) | Kept, and Explore-only. |
| `app` naming every app with that name | an app target resolves **one** app; a shared name returns candidates, picked by manifest | **N1** |
| `rules_check(app:A)` | the app target's `rules` section, whose checker rows become exactly check's #784 bucket for A (§2.4) | Kept from slice 4. |
| `rules_check(paths:G)` | the workspace `rules` section with `paths:G` | Kept. |
| `endpoints(app:A)` | the app target's `endpoints` section: a row with its handler or **any** site in A, keeping every opposite-side witness | Kept, apart from N1. |
| `endpoints(method, pathTemplate)` (single-endpoint form) | an `endpoint` target `"METHOD /template"` | Kept: a unique route directly, and each duplicate through `instance` (§2.4). **N2** for a missing route. |
| `endpoints` with `method` alone, `pathTemplate` alone, or `app ∩ method ∩ pathTemplate` | none in one request | **N2** |
| find `lookupKey` with `app` | an Explore `symbol` target, then check `path` | **N3** |
| metrics `scope:"directory"` with a `sourceSetId` | a `directory` target, over every source set | **N4** |
| references `groupBy` | `structure` (§2.3) | Kept as §2.3 spells it, apart from N1, N6 and N7. |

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
- **Views, by kind.** A directory target never needs the rules file, so legacy directory-only
  grouping keeps working under a missing or invalid rules file.

  | Target | Views | Legacy equivalent |
  |---|---|---|
  | `directory` D (`.` is the root) | **directory** only | `groupBy:"directory"` with `prefix:D` (none for `.`), with `depth` relative to D |
  | `workspace` | **app** only | `groupBy:"package"`, whole checkout |
  | `app` and `layer` | **app**, then **directory** | `groupBy:"package"` and `groupBy:"directory"` with that app's `app` filter. Directory `depth` counts from the root. |

  - The **app view** is #837 `package` grouping. It always has `noApp` as its own group,
    even with no app inventory.
  - The **directory view** is #775/#837 `directory` grouping at `depth`.
  - On app and layer targets, both views are the same sites, grouped differently. Their
    totals are never summed together.
- **Input:** an optional `depth` (1–32), accepted only when `aspects` names `structure`. It
  applies only to the directory view.
  - **Omitted** (the default), a directory group is the **whole directory name**, as #775
    groups without `depth`, at any path depth.
  - **Given,** it cuts groups to that many segments: below a directory target, as #837's
    relative depth, and below the root for app and layer targets.
  - `meta.structure.views[].depth` is null when `depth` was omitted.
  - Schema cost: no advertised default.
- **Spellings for a prefix.**
  - Package grouping restricted to a prefix P, with or without `app` or `paths`, is the
    workspace's app view with `paths:["P/**"]`. A directory target has no app view.
  - App ∩ P with #837's prefix-relative depth d is the app target's directory view, with
    `paths:["P/**"]` and the root-relative `depth` set to P's segment count plus d. Both
    sources and outside destinations are then cut at that same length, as #837 does.
  - Both rely on glob spelling, and the limits are N6.
- **Rows:** tagged `reference_group`, as `{view:"app"|"directory", source:GroupEnd,
  target:GroupEnd|ExternalIdentity|null, sites, production, test}`.
  - **`GroupEnd={group:Text, target:{kind,target}|null}`:**
    - `group` is the #775/#837 text.
    - A directory group's `target` is `{kind:"directory", target:<path>}`.
    - A detected app's `target` is its manifest path, which is unique even when names
      repeat. An authored app's is its name.
    - `noApp` has a null `target`.
  - Unresolved sites are rows with `target:null`. Self groups and external groups are rows
    like any other.
  - Each view's rows are in #775's order: `sites` descending, then source bytes, then
    target.
- **Meta:**
  - `meta.structure.views:[{view, depth|null, total}]`.
  - `meta.structure.externalPackages` gives the #908 descriptors of this page's external
    targets, each charged to the first row that needs it.
  - `meta.references.out` is the relation's `ReferenceHeader`, with #1688's one
    `completeness`.
- **Paging:** one section cursor over the views in order. `limit` (default 20, 1–50) is rows
  per page, inside 24,576 bytes. A page may cross views.
- **Failures:**
  - `invalid_rules` and `building`, for the app view only (workspace, app and layer
    targets), because it reads the rules capture and the assignment core as #837 does;
  - `deadline_exceeded`, for any target.
- **Lost:** N1 (one app per target), N6 (glob-composed prefixes) and N7 (a prefix with no
  indexed file).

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

**Duplicate routes.** Two routes can share one `METHOD /template` literal. Explore then
returns candidates that differ only in `identity`, which is `{ordinal, configuration}`. To
select one:

- Send the same `target` with `kind:"endpoint"`, `instance` set to the candidate's
  `identity` exactly, and `expectedBasis`.
- **The checks.**
  - Ordinals are local to a pin and a rules capture, so a missing `expectedBasis` fails
    `invalid_request`.
  - A configuration descriptor whose `contentHash` differs from the attempt's capture fails
    `revision_conflict`.
  - An ordinal that isn't one of the literal's routes at that basis fails `not_found`.
- **No discovery cost.** `instance` already exists as an open object (#1705). It now also
  accepts kind `endpoint`.
- **Guidance.** The ambiguity answer's note says how to select a candidate.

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
| workspace | describe | — | — | — | checkout verdict | all | — | M∩S | app view |
| symbol | #1584 | #1584 + §2.4 | #1584 + §2.4 | — | #1584 | #1584 | #1584 | — | — |
| file | #1584 | — | — | #1584 | #1584 | #1584 | #1584 | M∩S | — |
| prospective file | — | — | — | — | governance | — | — | — | — |
| directory | #1584 | — | — | #1584 | #1584 | #1584 | — | M∩S | directory view |
| endpoint (or one duplicate, by `instance`) | #1584 | #1584 | #1584 | — | #1584 | #1584 | #1584 | — | — |
| layer | #1584 | — | — | #1584 | #1584 | #1584 | — | M∩S | both views |
| app | #1584 | — | — | #1584 | #784 bucket (§2.4) | #1584 | — | M∩S | both views |
| rule | — | — | — | — | #1705 | — | — | — | — |

Defaults are unchanged for the existing kinds. The workspace defaults to `declaration`, and
a prospective file to `rules`.

**Explore's input** adds:

- kind `workspace`;
- aspects `metrics` and `structure`;
- optional `metric` and `depth`, each valid only with its aspect;
- `instance` with kind `endpoint`, not only `rule` (§2.4).

### 2.6 Completeness and labels, per new answer

| Answer | Completeness | `partial` | Freshness |
|---|---|---|---|
| workspace `declaration` | None. It's an inventory, not a relation. | describe's rule (not ready, or a nonzero partial or failed coverage count) | Each language's worst `semantic.freshness`. `catchingUp` on the envelope. |
| workspace `rules` | None. #1688 leaves rules unchanged, and the check counts are whole. | always `true` (structural) | Per row, least-fresh (#1640). Constraints only from `fresh` or `possiblyStale` bindings (#936). |
| `endpoints` (any target) | None | always `true` (matches aren't proof) | Structural, at the admitted index. |
| `metrics` | None. No probe yet says whether unmeasured source could hold a callable; that's follow-up work. | always `true`, with `syntaxOnly` (#989) | Measured syntax facts. |
| `structure` | #1688's one summary for M∩S's outbound relation, the same on every page and in every view. `truncated` is always false, since paging isn't truncation. | the summary's `status` (#1688) | Sums have no per-row label. Unfresh sites are in `unprovenSites`. |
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

- **No `offset`:** there is no cursor in any mode, as W2 and #211 have none.
- **No `lookupKey`:** Explore resolves exact keys.
- **No `compact`:** rows are always compact.
- **`limit`:** 1–50, default 10 in every mode. W2's default was 20.
- **`role`:** applies to `meaning` and `auto`. With `match:"name"` it fails
  `invalid_request`, because W2 has no role filter.

**Modes:**

- **`name` is W2 exactly.**
  - The query is 1–256 bytes: a literal name or ID substring, compared with ASCII `lower`
    and `instr`.
  - Tiers run exact, then prefix, then substring, with production before test within each
    tier.
  - It fetches one extra row to detect a cut.
  - With `app`, it keeps the matches among the first 500 ranked names (#851), and a full
    scan is `truncated` with reason `limit`.
- **`meaning` is #211 exactly, in #211's filter order.**
  - The query is 1–1024 bytes.
  - `role` filters each arm before that arm's depth cutoff.
  - The arms are fused by Decision 0018.
  - `app` then filters the **fused** ranked hits, before `limit` (#851; `src/mcp/search.rs`).
- **`auto`** (the default):
  - **A query of 1–256 bytes with no whitespace.** The page starts with the **exact-name
    tier**:
    - W2's tier-1 rows: ASCII case-folded name equal to the case-folded query;
    - selected by `app` exactly as W2 selects them, including the 500-name scan;
    - then filtered by `role`;
    - in W2's order, so mixed-role ties put production first.

    It takes at most `limit` of them. The `meaning` hits not already listed fill the rest of
    the page, filtered in `meaning`'s order.
  - **Any other query** is `meaning` alone.
  - There is no cursor and no hand-off.

**`data.exactName`** (in `auto`, when the query took the exact tier) makes the tier's
coverage visible:

| `status` | Meaning |
|---|---|
| `all` | Every exact-name match in the selection is listed. |
| `more` | Known exact-name matches were left out, by `limit` or by response bytes. |
| `unknown` | The app scan stopped at 500 names, so in-app matches past it are unknown. It wins over `all` and `more`, even when the tier didn't fill `limit`. |

With `more` or `unknown`, the envelope is `truncated`, with reason `limit` or
`response_bytes`.

The note says what `match:"name"` adds:

- prefix and substring tiers;
- no `role`;
- the same 500-name app scan.

It never promises every name match.

**Output:** `data={match, hits, completeness?, searchIndex?, exactName?, defaults?}`.

- **`Hit`:** `{kind:"symbol", target:SyntaxId, label?:StableKey, name, symbolKind, role,
  path, line, rank, matchedBy}`.
  - **`target`** is the exact round trip: Explore resolves it to exactly this declaration.
  - **`label`** is #1702/#1708's `path::name`. Explore may resolve it to candidates that
    include `target`.
  - **`matchedBy`** is a non-empty subset of `name`, `lexical` and `vector`, in that order.
  - **`defaults`:** values shared by every row are written once (#1672's section rule).
- **`completeness`** appears for `name` only.
  - It is `{status, truncated, gapDocuments, gaps (at most 3), limits:["procMacros"],
    note}`, from #1674's find probe and its syntax-ID rule.
  - `status` is `complete` exactly when `truncated` is false and `gapDocuments` is 0.
  - A full 500-name scan is `truncated`, so it is never `complete`.
- **`searchIndex`** appears for `meaning` and `auto`: the compact #211 status.
- **Bounds.**
  - The longest fitting ordered prefix within the 65,536-byte frame (#715).
  - When no hit fits, `hits` is `[]`, `truncated:true` and the reason is `response_bytes`.
    For `name`, `status` is `partial`.
  - The request is at most 16 KiB.
- **Failures:**
  - the common codes;
  - `invalid_request`: a query out of range for its mode, `role` with `name`, or a bad
    `match`;
  - `not_found`, for an unknown `app`;
  - `building`, `invalid_rules` and `bounded_work`, with `app` (#851, #1278);
  - `index_not_ready`, `revision_conflict` and `deadline_exceeded`.
- **Discovery:** the entry is at most 1,000 code-mode bytes. Prime's renderer prototype,
  with `exactName` and `defaults`, measured 988. The description is at most 256 bytes.
- **Parity, two parts.**
  1. **Before fitting:** the ordered relation that `name` and `meaning` produce, at equal
     explicit `limit`, equals `trellis_find_symbols`' and `trellis_search_symbols`' own
     relation.
  2. **On the wire:** each tool's longest fitting prefix and truncation are tested
     separately against its own frame. Search's compact rows can legitimately fit a longer
     prefix.
- **Tests:**
  - mixed-role exact ties;
  - an in-app exact match at ranked name 501: `unknown`, and not listed;
  - `role` filtering over a saturated scan: `unknown`;
  - exactly `limit` exact rows (`all`) and `limit+1` rows (`more`);
  - an app hit just past an arm's cutoff (`meaning` keeps #211's membership);
  - a byte clip of the exact tier and of the first hit;
  - a label shared by two declarations (candidates contain `target`);
  - every hit's `target` round-trips through Explore.

### 3.2 `trellis_show`, retargeted

`trellis_show` has a **profile-dependent contract** (§4).

- `full` and `all`, and `default` before the flip, keep #818's classic input, checks and
  dispatch unchanged.
- `preview` (from slice 6) and `default` (from the flip) get the retargeted form.

**The retargeted form:**

- **Input:** `{schemaVersion:1, target, kind?:"symbol"|"file", view?:"sequence"|"class"|
  "source", line?, workspace?, expectedBasis?}`.
  - `view` is a named, versioned enum, independent of `kind`.
  - A `symbol` defaults to `sequence`, and also takes `class`. A `file` takes `source`, with
    `line`.
- **Resolution** is Explore's, for indexed symbols and files only. It never resolves a
  prospective file.
- **Checks** (#818's, in order):
  1. the stale pin;
  2. existence;
  3. the view's bounds, through the browser's own reads.
- **Side effect** (#818's): a target that passes is recorded only at the final successful
  send decision.
- **Misses and ambiguity** keep #818's successful typed outcomes, with Explore's guidance
  added:
  - a lookup miss is `not_found`, plus `data.candidates`;
  - an ambiguous literal is `invalid`, plus `data.candidates`.

  Neither records anything.
- **Discovery:** the entry is at most 864 bytes. Prime's prototype, with `candidates`,
  measured 850, against 1,025 for the classic entry.

**Open item: show and Combine.** The owner (2026-12-17): "trellis_show will need to figure
out how it fits with Combine later." How `trellis_show` relates to Combine, the
rules-language and composition work (#1263–#1277), is decided later, not here.

The retargeted form promises less than "every Explore target is showable": today it shows
`symbol` and `file` targets only. A later showable kind or view is an addition to its enums.
Slice 6 must not prevent that:

- the view stays an extensible enum, separate from the target kind;
- the target is Explore's target form;
- the outcome stays #818's, with only `candidates` added.

## 4. Profiles, stages and budgets

**List-and-call membership per stage.** A connection lists and accepts exactly its set, and
dispatches show by the set's contract.

| Set | Slices 1–4 | Slice 5 | Slice 6 | From slice 7 (the flip) | After slice 9 |
|---|---|---|---|---|---|
| `default` | 15 classic tools | same | same | Explore, search, retargeted show | same (the only set) |
| `full` | – | – | – | 15 classic tools, classic show | removed |
| `all` | 15 classic + `read_source` | same | same | same | removed |
| `explore` | Explore only | Explore only | Explore only | Explore only | removed |
| `preview` | – | Explore, search | Explore, search, retargeted show | removed: it becomes `default` | – |

- **`explore` stays pure.** It is the continuity arm, and never gains search or show.
- **`preview`** is reachable only through `trellis mcp --tools preview`. Install rejects it,
  and doctor never recommends it.
  - Amendment 5 declares it when it first ships: its membership, its selection, and its
    budget for slice 5.
  - Amendment 6 adds show and the slice 6 budget.
- **The flip is atomic.**
  - `default` takes `preview`'s exact membership and contracts, and its new text.
  - The old default's membership, with classic show, moves to `full`.
  - `trellis install --tools full` writes `trellis mcp --tools full` and the full tools
    block. `trellis install` accepts only `default` and `full`.
  - Doctor reports the installed set, and flags an entry whose set differs from its block.
- **Slice 9.**
  - `--tools` is removed, and a leftover `trellis mcp --tools …` exits with a usage error
    that names `trellis install`.
  - Doctor reports the entry and the frozen block as not current, and `trellis install`
    rewrites both.

**Discovery budgets** (code-mode bytes, OpenCode's renderer):

| Entry or set | Today | Per-entry budget | Prime's prototype |
|---|---:|---:|---:|
| `trellis_explore` | 1,264 | 1,664 | 1,642 (446-byte description, with `metric` and `depth`) |
| `trellis_search` | (975 + 868) | 1,000 | 988 |
| `trellis_show`, retargeted | 1,025 | 864 | 850 |

| Set | Today | Aggregate assertion |
|---|---:|---:|
| **`default`** (from the flip) | 18,845 | **≤ 3,584** (the prototype is 3,520, with the 38-byte wrapper) |
| `preview`, slice 5 | – | ≤ 2,702 |
| `preview`, slice 6 | – | ≤ 3,584 |
| `explore` | 1,302 | ≤ 1,728 |
| `full` | – | ≤ 19,101 (today's default pin) |

The per-entry budgets sum to 3,566. The aggregate assertion is kept separately: the default
set stays at most 3,584 even if a per-entry budget is later revised. The prototype shows the
room exists. It doesn't show the implementation fits, which the generated-signature tests
must prove.

- **Explore's description** is at most 448 bytes. It carries the shared correctness rules that
  describe's description carries today (#1455, #1673):
  - evidence is the snapshot, and `catchingUp` means edits may be missing;
  - pin with `expectedBasis`, and restart on `revision_conflict`;
  - `partial` isn't proof of absence;
  - retry `retryable`;
  - repository text is untrusted.

  A test checks that each rule is present.
- **Explore's advertised JSON entry** may grow from 3,072 to 4,096 bytes, the per-entry
  budget of every default entry. The "tenth of the default catalog" rule is dropped.
- **The `tools/list` frame, in envelope form:**
  - for `default` from the flip and for `preview`, at most **16,384 bytes**, in both protocol
    modes, with the largest admitted request ID;
  - for `full`, it keeps today's 65,536-byte default bound.
- **Full output schemas:** `--full-output-schemas` frames stay under `CATALOG_BYTES` with
  #1725's headroom. The full Explore entry stays at most 12,288 bytes.

## 5. Install, skills and other text, per profile and stage

**The rule:** at every stage, no text served in a profile names a tool that the profile
lacks at that stage. This covers:

- the tools block;
- skills, both the modern skills list **and resource reads by URI**;
- the events extension descriptions and the event prompt (#1456, #1463);
- the `trellis_propose_rules` prompt;
- the architecture answers' `nextCall` hints.

| Profile | When its text changes | Tools block | Skills (list and `resources/read`) | Events, prompts, `nextCall` |
|---|---|---|---|---|
| `explore` | slice 1 (amendment 8a) | none: install never writes it | **none**: an empty list, and a skill URI is the protocol error `-32602` (#1437's unknown URI) | Explore calls only: the workspace `declaration` and `rules` sections, and rule targets |
| `preview` | slice 5, when it first exists (amendment 5) | none | none | as `explore`: it never names search or show |
| `default`, before the flip | unchanged | today's | today's | today's |
| `default`, from the flip | slice 7 (amendment 8b) | Explore-first (below) | the four skills, rewritten Explore-first | Explore and search calls |
| `full`, `all` | slice 7 | today's body, frozen as `tools_block_full.md` | today's skills, frozen in `skills/full/` | today's text |

`explore` sessions today are served skills and event text that name tools they lack. Slice 1
fixes that, once the workspace kind can answer what the text points to. All arms are re-run
in one gate run, so comparing them is unaffected.

**The Explore-first tools block (from the flip):**

1. Start with `trellis_explore {target:".", kind:"workspace"}`.
2. Find code with `trellis_search`, and pass a hit's `kind` and `target` to Explore.
3. A callable's default sections are declaration, callers and callees. Page a section with
   its `nextOffset` and the same `expectedBasis`; `complete` needs no grep.
4. Before finishing a cross-directory change, read the workspace's `rules` section.
5. The four skills have the details.

**The skills (from the flip):**

| Skill | Rewrite |
|---|---|
| explore-checkout | workspace `declaration`, then `trellis_search`, then symbol sections hop by hop, then `structure` (workspace apps, `.` directories), then `endpoints` |
| impact-analysis | search or a direct target, then `callers` paged to a pinned last page, then the file's `references` (`in`), then file and workspace `rules`, through rule-target `nextCall` |
| evidence-freshness | Explore's `basis` and section labels, and the workspace `language` rows |
| propose-rules | workspace `declaration` (apps), then `structure`, then directory or file `references` for exceptions, then workspace `rules` and rule targets to test a draft |

- **The summary block's pointer line** (#1371) names the CLI in every profile: "`trellis
  rules check` checks a change against it".

**Tests at each stage, in every profile that exists at that stage:**

- the skills list, and each skill URI read;
- the prompt and event descriptions;
- the `nextCall` hints in answers;
- show dispatch for both contracts, from slice 6;
- the installed config, tools block and doctor, from the flip.

## 6. Contract amendments

All go under `docs/amendments/mcp-readonly-pilot-contract/` unless noted. Each one is written
with its slice, and gets its one-line pointer at each rule it supersedes when it is ratified.

| # | Amendment | Slice | Supersedes or amends (each gets a pointer) |
|---|---|---|---|
| 1 | `1744-explore-workspace-target` | 1 | #1584 input, resolution table, applicability, rows and meta; #1639 and #1705 lookup misses; W1 describe data; #780 `coverageDocuments` (moved to the CLI) |
| 8a | `1744-explore-profile-text` | 1 | #1437 (no skills in `explore`); #1456 and #1463 text in `explore`; #1705 hint selection |
| 2 | `1744-explore-metrics` | 2 | #1584; #989 population and selectors (N4); [metrics.md](../metrics.md) population text |
| 3 | `1744-explore-structure` | 3 | #1584; #775 and #837 groups, depth, prefix and order (N6, N7); #908 per-page descriptors; #1688 header on grouped rows |
| 4 | `1744-explore-parity` | 4 | #1584 resolution (prospective file; endpoint `instance`) and app-target rules rows (#784 bucket); the #1376 rules_for path validator (`1376-rules-for`); #1700 and #1674 (Explore pinned last page); #1638 for Explore (the elsewhere predicate) |
| 5 | `1744-trellis-search` | 5 | W2 find; #211 search; #715 compact find and search; #1674 find labels; #1702 candidate labels. It also declares the `preview` set, its selection, its text and its slice 5 budget, amending #1597's tool sets. |
| 6 | `1744-show-targets` | 6 | #818, for `preview` and, from the flip, `default` (Combine stays open); `preview`'s slice 6 membership and budget |
| 7 | `1744-tool-profiles` | 7 | #1597 tool catalog and sets; #1584 session selection; #1590, #1682 and #1698 advertised envelopes; #1684 full Explore entry; #1725 frames; #1673 describe's shared rules, moved to Explore |
| 8b | `1744-usage-text` | 7 | #1437 skills; #1456 events; #1463 event prompt; #1371 summary pointer; #769 `nextCall` hints, for `default` and `full`. It also updates `docs/agent-install.md`. |
| 9 | `1744-remove-legacy-catalog` | 9 | W1–W5; #40 call graph; #129's tool sections; #775/#837 tool text; #851 endpoints tool and `app` arguments; #989 tool; #1373 rules diff tool; #1376 rules_for tool (`1376-rules-for`) and its proposed-diff input (`1376-proposed-diff`); the per-tool #1590/#1673/#1698 entries; the `full`, `all`, `explore`, `preview` and `--tools` text. The CLI contracts are unchanged. |

Each catalog-changing amendment states its `toolVersion` under the once-per-batch rule.

## 7. Slices

Main stays shippable after every slice. Before the flip, `default` and `all` are unchanged.
`explore` gains only Explore's new kinds and aspects and safe text. `preview` is opt-in.

| # | Slice | Needs | Acceptance |
|---|---|---|---|
| 0 | **Prerequisites,** their own issues: #1743 (Explore deadlines), #1688 (PR #1730) and #1740 (completeness in `page`, moved to 0.3) | – | #1743's repro calls answer within the deadline on the bench corpus. #1688 is merged. #1740 is merged before slice 8. |
| 1 | **`workspace` kind** (`declaration`, `rules`, `endpoints`); `trellis status --coverage-documents [--language L]`; `explore`-profile text | #1743 | Parity at one basis: `declaration` against describe (status, languages, apps in all four states); `rules` against `rules_check` with and without `paths` (rows, header counts, #714 order, pages, `nextCall`); `endpoints` against unfiltered `trellis_endpoints`, with duplicate routes and `clientOnly`. `index_not_ready` carries progress. The CLI flag lists #780's documents and reasons. On the hard2 corpus, workspace `rules` is no slower than `rules_check` (median of 5). The `explore` text tests (§5). Amendments 1 and 8a. |
| 2 | **`metrics`** | – | Parity with `trellis_metrics`: revision, directory and app, each metric, with and without `paths` (M∩S, counts, partial files). File and layer populations equal the filtered revision ranking. `metric` without the aspect, and an unpinned offset, fail `invalid_request`. Amendment 2. |
| 3 | **`structure`** | #1688 | Directory targets: directory-view rows equal `groupBy:"directory"` with that `prefix` and `depth`, including under a missing or invalid rules file. Workspace: app-view rows equal `groupBy:"package"`. App and layer targets: both views equal the legacy groupings with that app's filter. The §2.3 prefix spellings, against `prefix` with `groupBy` for ordinary names. Fixtures: unresolved, external and self groups; repeated app names; a page crossing views; #908 descriptors per page; the destinations unfiltered; equal per-view totals; one completeness. Amendment 3. |
| 4 | **Parity:** app-target rules, endpoint `instance`, prospective files, pinned last pages, the elsewhere predicate | – | `rules_check(app)` parity, with destination-attributed instances and overlapping `paths`. `endpoints(app)` parity: a row kept only by a client site past the first five keeps its whole opposite side. Each duplicate route's candidate, sent back as `instance` with `expectedBasis`, answers that route; a changed rules capture fails `revision_conflict`. Prospective files: malformed paths, missing and invalid rules, a cold core (no `building`), a valid unindexed path, `paths` exclusion. Pinned-last-page and elsewhere relations against an independent enumeration (§2.4). References: unfiltered destinations, S→M inbound with unresolved sites in M, the native-to-producer page hand-off at one pin. Amendment 4. |
| 5 | **`trellis_search`; `preview` = Explore + search** | – | §3.1's tests. The `preview` list, dispatch and text tests (§5). `preview` discovery at most 2,702 bytes. Amendment 5. |
| 6 | **`trellis_show` retargeted; `preview` adds it** | 5 | #818's outcomes and side effect under both contracts. Show dispatch per profile: classic in `default`, `full` and `all`; retargeted in `preview`. Candidates on `not_found` and `invalid`. A prospective file is never shown. Show at most 864 bytes, and `preview` at most 3,584. §3.2's Combine constraints. Amendment 6. |
| 7 | **The flip** (§4); `default` and `full` text (§5); `install --tools full`; doctor | 1–6 | Per-profile tests in all four profiles. `default` discovery at most 3,584 and its frame at most 16,384 in both protocol modes. An installed-binary MCP smoke on `default` and `full` (release dogfood). Amendments 7 and 8b. |
| 8 | **The removal gate** | 7, #1740 | Below. |
| 9 | **Removal** (§4) | 8 and the owner's review | The removed tools' MCP tests are rewritten against Explore and search, or deleted with the operation (§1). Install repairs leftover `--tools` entries and frozen blocks. Amendment 9. |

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
  prospective rules, `name` search and show. A benchmark pass approves no narrowing: the
  owner approved N1–N7 in §8, and any further loss needs its own approval.
- **The owner reviews** the report before slice 9 starts.

## 8. Narrowings (approved by the owner, 2026-12-17)

Every selection the old tools had is either kept (§1.1) or listed here, dropped. The owner
approved N1–N7 as a set on 2026-12-17.

| # | What is lost | Where it shows | Why drop it |
|---|---|---|---|
| **N1** (approved by the owner 2026-12-17) | One `app` value selecting **every** app with that name. An Explore app target resolves one app, and a shared name returns candidates (each with its manifest). Search's `app` filter keeps the union. | references, rules check, endpoints, metrics and `structure` on app targets | A duplicate app name is rare, the candidates name each manifest, and a union would break Explore's one-target resolution. |
| **N2** (approved by the owner 2026-12-17) | Endpoint filters that aren't one route: `method` alone, `pathTemplate` alone, and `app ∩ method ∩ pathTemplate` in one request. A missing route becomes `not_found` with suggestions, where `trellis_endpoints` answered an empty success. | `trellis_endpoints` | The workspace and app `endpoints` lists cover browsing. A route is one target, and its `callers` pages every site rather than sampling 50. |
| **N3** (approved by the owner 2026-12-17) | Find by `lookupKey` restricted to an `app`. | `trellis_find_symbols` | A key is already specific, and the candidates show each path. |
| **N4** (approved by the owner 2026-12-17) | Metrics restricted by `sourceSetId`. Explore's directory spans source sets. | `trellis_metrics` | There is one source set per checkout today. |
| **N5** (approved by the owner 2026-12-17) | `trellis_read_source`'s arbitrary pinned line range, checked against `expectedContentHash`. Explore `source` pages from a section offset. | `trellis_read_source` (`all` only) | #1597 already moved it out of the default, and agents read files with their own reader. |
| **N6** (approved by the owner 2026-12-17) | Three prefixed selections are spelled only through `paths` globs written under the prefix P. (1) `prefix` combined independently with `app` or `paths`, in file mode or grouped. (2) **Package grouping under a prefix**, `groupBy:"package"` with `prefix`, even with no `app` or `paths`: it is the workspace's app view with `paths:["P/**"]`, because a directory target has no app view. (3) App ∩ prefix with #837's prefix-relative `depth` d: it is an app target with a root-relative `depth` of P's segment count plus d, so the total is limited to 32. In all three, a P containing glob metacharacters (such as `generated/[v1]`) can't be spelled, because path globs have no escaping. In (1) the caller does the glob intersection, which isn't a general equivalent. | references with `prefix` and `app` or `paths`; `groupBy:"package"` with `prefix`; `groupBy:"directory"` with `prefix`, `app` and `depth` | These combinations are uncommon, and ordinary directory names spell exactly. A literal-prefix input would cost discovery bytes in every turn. Directory grouping under a literal prefix needs no glob (a directory target), and whole-name depth is kept (omitted `depth`). |
| **N7** (approved by the owner 2026-12-17) | A `prefix` with no indexed file under it: legacy answered an empty success, and an Explore directory target is a lookup miss (`not_found`, with suggestions). | references and `groupBy` with `prefix` | A miss with suggestions is more useful than an empty answer for a directory that holds nothing indexed. |

Not narrowed, because §1.1 and §2.3 keep them:

- `prefix` on its own (a directory target, which works for any literal directory);
- directory-only grouping under a missing or invalid rules file (directory targets read no
  rules);
- directory grouping with whole directory names, at any path depth (omitted `depth`, §2.3);
- `rules_check(app)` (the #784 bucket);
- `endpoints(app)` with every witness;
- duplicate routes (through `instance`);
- inbound references.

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

- how `trellis_show` relates to Combine (§3.2).

**Narrowings:** N1–N7 were approved by the owner as a set on 2026-12-17 (§8).

Prime's review accepted the simplifications in §1: rules diff to the CLI, no multi-hop MCP
graph, and the dropped producer selection, check `status` and external enumeration.
