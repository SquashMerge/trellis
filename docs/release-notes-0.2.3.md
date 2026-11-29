# Trellis 0.2.3 release notes

**Version:** `0.2.3`. **Release date:** on tag. These notes cover pull requests merged
after the [0.2.2 release](release-notes-0.2.2.md) (tag `v0.2.2`) through
[PR #1385](https://github.com/SquashMerge/trellis/pull/1385), the last to merge. This release trims the memory
that 0.2.2's incremental Architecture snapshot kept, and makes Architecture work on larger
checkouts:

- **Faster edit builds:** on Trellis's own checkout, a body-only Architecture edit build
  takes about half the time it did.
- **Smaller kept state:** the trims of the kept state lower the live heap after the
  start-up build by 28 MiB (#1339) and 206 MiB (#1345).
- **First-index memory:** the medium synthetic cohort's first-index peak, 0.2.2's largest
  memory regression, halves.
- **Larger checkouts:** Architecture now builds on the 1,000- and 10,000-file synthetic
  cohorts, which 0.2.2 refused. Their measured build peaks were within the owner's 2 GiB
  medium and 7 GiB large budgets.
- **Semantic imports:** a batch import no longer holds readers out for its whole
  publication. In the #995 measurement, the longest stretch fell from about 25 s to 1.9 s.
- **Fresher evidence:** semantic evidence stays `fresh` after an edit in another
  language.
- **Daemon stop:** `trellis daemon stop` no longer waits for accepted work to finish, and
  clients that arrive during a stop wait for the next daemon.
- **Rules:** a rules file can map virtual import specifiers to files, and an app can
  declare which layers of another app it may use, so that use is judged.

The MCP `toolVersion` goes from **34 to 37**. The native extractor stays `native-v20` and
`metricsVersion` stays `metrics:v1`. The index schema goes from **49 to 50**, so every
checkout is re-indexed on first use. See [Compatibility](#compatibility).

## Performance

### How it was measured

Unlike 0.2.2, this release has no release-wide A/B. Every figure below comes from the A/B
its pull request ran, and the PR's description gives its binaries, run count and method.
Each run used a private HOME and the shared heavy-run lease. The runs were taken against
different `main` commits, so their savings don't add up across rows. Figures are medians
unless a range is shown.

### Results

| Measure | Before | After | Change | PR |
| --- | ---: | ---: | ---: | --- |
| Architecture edit build, Trellis's own checkout, semantic, body-only edit | 3,683 ms | 1,866 ms | −49% | #1315 stack |
| Architecture edit build, Trellis's own checkout, native only | 3,500 ms | 1,766 ms | −50% | #1315 stack |
| Read A in that edit build, semantic / native | 974 / 940 ms | 26 / 52 ms | −97% / −95% | #1315 stack |
| Daemon CPU over the run, semantic / native | 115.5 / 86.1 s | 93.8 / 66.9 s | −19% / −22% | #1315 stack |
| Daemon CPU over 5 semantic edits, nobody reading | 37.6 s | 31.2 s | −17% | #1374 |
| Live heap after the start-up build, Trellis's own checkout, semantic | 784 MiB | 756 MiB | −28 MiB | #1339 |
| Live heap after the start-up build, Trellis's own checkout, semantic | 784 MiB | 578 MiB | −206 MiB | #1345 |
| Live heap after 5 edits, Trellis's own checkout, semantic | 918 MiB | 708 MiB | −210 MiB | #1345 |
| Footprint after 5 edits, Trellis's own checkout, semantic | 1,749 MiB | 1,004 MiB | about −0.4 to −0.75 GiB | #1345 |
| First-index footprint peak, medium synthetic cohort | 1,215 MiB | 596 MiB | −51% | #1364 |
| First-index footprint peak, Trellis's own checkout / large synthetic cohort | 1,245 / 2,040 MiB | 1,041 / 1,792 MiB | −16% / −12% | #1364 |
| Architecture stored charge, medium synthetic cohort | 641.3 MiB, refused | 346.5 MiB, builds | −46% | #1358 |
| Architecture stored charge, Trellis's own checkout | 472.6 MiB | 202.1 MiB | −57% | #1358 |
| Architecture build peak, medium synthetic cohort | 2,046–2,244 MB | 1,631–1,650 MB | under 2 GiB | #1360 |
| Architecture build peak, Trellis's own checkout | 1,211–1,414 MB | 953–981 MB | lower | #1360 |
| Architecture build peak, large synthetic cohort | 12.27–12.63 GiB | 6.07–6.83 GiB | under 7 GiB | #1369 |
| Architecture, large synthetic cohort, bounds on | refused | builds, peak 6.81–6.89 GiB | under 7 GiB | #1383 |
| Read A phase peak, large synthetic cohort | 5,191–5,208 MB | 4,176–4,748 MB | about −0.5 to −1 GB | #1359 |
| Longest stretch a semantic import holds readers out, import 1 / 2 | 24.6 / 23.4 s | 1.9 / 1.5 s | −92% / −94% | #1382 |
| Semantic import's publishing transaction, import 1 / 2 | 24.6 / 23.4 s | 0.18 / 0.39 s | −99% / −98% | #1382 |

How each row was measured:

- **#1315 stack:** `main` 5d2abf4e against the stack's head, n=3 per binary per mode.
- **#1339 and #1345:** each against `main` aca221ae, which already had the stack, n=3 per
  side, on the same `main` runs.
- **#1374:** one binary with the change switched off and on, n=3 per arm, interleaved.
- **#1364:** one binary with its cap off and on, n=2 on medium and n=1 otherwise.
- **#1358:** #1357's head against its own, n=2 on medium and n=1 on Trellis.
- **#1360:** `main` d82f7828 against the step-3 prototype, n=2–3, with Read A's totals
  skipped on both sides.
- **#1369:** `main` 393209b7 against #1360 with #1357, #1358, #1359 and this change,
  interleaved, n=3, with the totals lifted.
- **#1383:** the follow-ups' head with every bound on. Its peak is the daemon's whole-run
  peak, through the first index and the first Architecture build, n=2.
- **#1359:** `main` d82f7828 against the step-3 prototype with this change, n=4 against
  n=6.
- **#1382:** the #995 harness. A rust-analyzer import of this repository (import 1), then
  an import after 29 Rust files change (import 2).

Some things didn't move:

- **Settle time:** with the #1315 stack, edit to settled Architecture on Trellis's own
  checkout stayed level (2.99 → 2.89 s semantic, 1.28 → 1.26 s native), and so did the
  start-up build.
- **#1374:** edit to settled also stayed level (2.91 → 2.93 s).
- **#1382:** import wall time moved by −3% / +12% (255 / 225 s → 248 / 252 s).

### Incremental Architecture, Stage 2

The Architecture owner now keeps more of its last build between builds, so a body-only edit
reads and parses only what changed
([#1315](https://github.com/SquashMerge/trellis/issues/1315)). Each kept part gives exactly
what a full build gives. In the core, http and semantic suites, verify mode compared every
build and found 0 differences.

- **Kept native documents:** the next Read A reads only the documents whose identity
  changed. Kept documents get the IDs that a read at the build's own revision decodes. One
  listing query replaces the per-document fingerprint queries (952 on Trellis's own
  checkout). A Read A that stops leaves the kept documents in place
  ([#1332](https://github.com/SquashMerge/trellis/pull/1332)). Storage now mints a kept
  document's proof ID ([#1392](https://github.com/SquashMerge/trellis/pull/1392),
  [#1326](https://github.com/SquashMerge/trellis/issues/1326)).
- **The Rust catalog's per-file half is kept:** an incremental build re-indexes and
  re-scans only the changed Rust files and splices them in, then runs the cross-file phases
  as a full build does. Some changes move another file's result: a changed block-scope count
  or outgoing macro state. Then the build declines and parses every Rust file. A clean Rust
  source is replayed without its tree; its private-glob reads are recorded in its charge
  plan ([#1333](https://github.com/SquashMerge/trellis/pull/1333)).
- **Interface extraction is kept per extractor:** six extractors keep their output and Work
  while a digest of what they read is unchanged. They are Rust routes, Rust `reqwest`
  calls, JavaScript/TypeScript routes and calls, Python and Java. Matching calls to routes
  always runs again. A kept part that doesn't fit the build's budget retries the build in
  full ([#1334](https://github.com/SquashMerge/trellis/pull/1334)).
- **An older retained base when the newest needs a full build:** the owner retains two
  cores. When the newest needs a full build (`DirtyMajority`, a changed document set, a
  catalog gate), the build compares against the older one and builds on it if it can. This
  covers slow semantic catch-up. There, a native-only build published in full made the
  catch-up build run in full too. An ordinary edit still compares against one base
  ([#1342](https://github.com/SquashMerge/trellis/pull/1342)).
- **No eager build of a head whose catch-up is queued:** in semantic mode each edit
  publishes a native-only head, then the semantic catch-up that supersedes it. The owner
  no longer builds the native-only head on its own while that head's catch-up is queued.
  That build cost about 1.3 s of CPU per edit and was never used. The head is still built
  in three cases:
  - when a read asks for it;
  - when the catch-up publishes;
  - when a catch-up unit ends without publishing, so a stuck catch-up never starves
    Architecture.

  The trade: the catch-up build now reads the edited document itself, about 45 ms more per
  build ([#1374](https://github.com/SquashMerge/trellis/pull/1374)).
- **Contract text caught up** with 0.2.2's incremental gates: every reference language's
  catalog digest, and catch-up builds that stay incremental
  ([#1331](https://github.com/SquashMerge/trellis/pull/1331)).

### Less memory

The kept state above cost memory, as 0.2.2's kept snapshot had. The owner accepted that
trade-off on 2026-11-25, with trims to follow under
[#1313](https://github.com/SquashMerge/trellis/issues/1313). These trims are merged:

- **Charge plans are held compactly:** a retained core's per-source charge plans now use
  52-byte records, one text arena per source and a shared label table. Before, each request
  kept a full record with its own strings. On Trellis's own checkout the plans fell from
  33.6 MB to 17.5 MB over the same 139,290 requests. Endpoint and eligibility arrays are
  shared between the dependency index and the cores
  ([#1339](https://github.com/SquashMerge/trellis/pull/1339)).
- **Kept native rows hold no per-row copies** of their document's key, native revision or
  proof ID; a later Read A refills them. The decoded row vectors are sized exactly. This
  costs about 20 ms per edit build's Read A
  ([#1345](https://github.com/SquashMerge/trellis/pull/1345)).
- **Each prepared publication batch is capped at 8 MiB of raw spool bytes,** on top of
  its document count, so the two batches alive at once no longer grow with document size.
  A document over the cap forms its own batch. The cap changes only when the next batch's
  decode starts. The rows written and the first error stay the same
  ([#1364](https://github.com/SquashMerge/trellis/pull/1364)). This addresses the medium
  cohort's first-index regression listed in
  [0.2.2](release-notes-0.2.2.md#memory-regressions), +492 MB to 1,213 MB against 0.2.1.
  #1364 measured that peak at 1,215 MiB without the cap and 596 MiB with it.

### Architecture on larger checkouts

0.2.2 refused Architecture on the 1,000- and 10,000-file synthetic cohorts with an
unnamed `bounded_work` ([#1321](https://github.com/SquashMerge/trellis/issues/1321)).
Owner rulings of 2026-11-26 set Architecture's build-peak targets: **2 GiB on the medium
cohort and 7 GiB on the large one**. In the PRs' measured runs, both cohorts built within
them.

- **Each bound is named, with the observed value.** The totals report the whole
  revision's value. The CLI prints the bound. MCP says
  `Architecture projection work bound exceeded: <bound>` for every `bounded_work`. The
  browser's Architecture routes answer 503 `bounded_work` with that message instead of
  `Storage is unavailable` ([#1357](https://github.com/SquashMerge/trellis/pull/1357)).
- **The stored total counts only what Read A decodes:** each document's source and its
  declaration, signature, header, parameter, call and region rows, plus the retained
  inputs. References, coverage roles, capability and macro rows and class rows no longer
  count. The medium cohort charges 346.5 MiB, Trellis's own checkout 202.1 MiB and the
  large cohort 1.494 GiB ([#1358](https://github.com/SquashMerge/trellis/pull/1358)).
- **The stored total is 2 GiB, up from 512 MiB, and the 256 MiB source total is dropped.**
  Capture already caps a checkout's source at 256 MiB, and reference admission still checks
  it. 2 GiB is 1.34× the large cohort's charge. A revision over it is still refused, typed
  `bounded_work` (`architecture stored total: <N> bytes, over the 2 GiB limit`). The
  2 MiB per-document bound and the 16 MiB per-input bound are unchanged
  ([#1383](https://github.com/SquashMerge/trellis/pull/1383)).
- **A document over 2 MiB is kept as its file module.** Such a document is indexed only
  under a raised `--max-file-bytes`. It no longer refuses the whole revision's
  Architecture. It is kept as its root file module, with no calls or regions, and is never
  parsed. `partialFiles` names it with reason `oversized`. The rest of the revision reads,
  resolves and evaluates as usual, and Rules' inheritance roles skip it too
  ([#1384](https://github.com/SquashMerge/trellis/pull/1384)).
- **Read A decodes a chunk at a time:** each 256 MiB of fetched rows is decoded as soon as
  it is read. Before, every document's raw rows were held until the end. The bound rules
  are unchanged: every header is still charged, and a decode failure is reported only
  after every bound has passed
  ([#1359](https://github.com/SquashMerge/trellis/pull/1359)).
- **Large reads parse in language lanes.** A read whose parsed documents total over 8 MiB
  of source works through one group of languages at a time. Each group is parsed, its
  catalogs are built, and its trees are dropped before the next group starts. Before, every
  tree was held at once. A smaller read is the single pass as before
  ([#1360](https://github.com/SquashMerge/trellis/pull/1360)). Each lane prepares its
  sources while its catalogs build
  ([#1369](https://github.com/SquashMerge/trellis/pull/1369)).
- **The References work allowance is 1.25× larger:** it is now
  `min(100,000,000, 6,250,000 + 25,000·N + 640·K)`, by owner ruling on #1359. This
  restores about 20% headroom on Trellis's own `src/**`, which had 0.5% left. The Rules
  allowance is unchanged ([#1370](https://github.com/SquashMerge/trellis/pull/1370)).

The PRs compared the rules, references and endpoints answers byte for byte, after
renaming the binary-specific revision and proof IDs, and found no difference. Verify mode
compared every build of two edit series and found none either.

The lanes trade time for memory. The four catalogs no longer build at once, so a large
build is slower. Against `main` 393209b7, #1360 alone measured +10%, and with #1369 it is
+7% (+4.8% / +7.0% / +9.5% per pair). On medium and Trellis's own checkout, #1360 measured
+4–5%.

### Readers during a semantic import

A batch import (a manual or automatic producer run) used to write its raw batch and
payloads inside the publishing transaction. That transaction spilled almost at once, and
held every reader out for most of the import: 25–30 s of `rebuild_in_progress` or
`store_unavailable` for a rust-analyzer import of this repository.

The import now pre-writes those rows in short transactions of about 64k rows. Nothing
names them until the publication does. One small transaction then publishes the revision,
manifest, selection and pin, under the same exact-head check. Readers answer from the
previous head throughout. A crash, a failed publication or a lost race leaves only rows
nothing names, and maintenance collects them. The journal mode and durability are
unchanged ([#1382](https://github.com/SquashMerge/trellis/pull/1382), option C2 by owner
ruling on [#995](https://github.com/SquashMerge/trellis/issues/995)).

In the PR's runs, no MCP read or `producer status` failed during either import, against
10 and 4 `rebuild_in_progress` before. In total, readers wait longer than before
(46 / 50 s, against 24.7 / 23.4 s), but in short pieces. The longest measured were
1.9 s and 1.5 s in the two imports. The pre-write transactions are capped by row count;
no time bound is imposed.

### Costs

Some figures rose:

- **The #1315 stack's kept state:** against `main` 5d2abf4e, footprint after the edit
  series rose by 110 MiB (semantic) and 219 MiB (native). The edit-series footprint peak
  rose by 374 and 174 MiB, and idle after start-up or restart by 7–36 MiB. #1339 and #1345,
  above, were measured after it.
- **First index with the 8 MiB batch cap** was slower (#1364):
  - medium cohort: 12.13 → 12.38 s (+2%);
  - Trellis's own checkout: 9.03 → 9.58 s (+6%, n=1);
  - large cohort: 62.19 → 63.19 s (+1.6%, n=1).
- **Architecture builds in lanes:** large +7% against `main`, medium and Trellis's own
  checkout +4–5%, as described above.
- **Read A after #1345:** about +20 ms per edit build.
- **Semantic catch-up build after #1374:** about +45 ms, while total CPU falls.
- **Semantic imports:** more total time locked, in short pieces, and import 2 took 12%
  longer (#1382).

## Semantic evidence

- **An edit in another language keeps evidence fresh.** Freshness now compares a
  manifest of the documents in the producer's own languages, not the whole checkout's. A
  `tools/*.py` change used to leave rust-analyzer's and scip-typescript's evidence
  `possiblyStale`. `describe` then said `available: false`, and every call stopped at the
  root as `staleTarget`. Now that evidence stays `fresh`. An edit in the producer's own
  languages still leaves its evidence `possiblyStale`. Retained historical evidence is
  unchanged ([#1335](https://github.com/SquashMerge/trellis/pull/1335),
  [#1327](https://github.com/SquashMerge/trellis/issues/1327)).
- **A manifest change makes producers due:** with automatic re-runs on, a change to a
  manifest, lockfile, project config or ignore file makes every producer with an imported
  run due, because those inputs are compared checkout-wide. A change confined to other
  languages' documents still doesn't (#1335).
- **Absent ignore files don't count:** only present `.gitignore`/`.ignore` files enter the
  revision's config hash. A file in a new directory without one changes no producer's
  freshness or due state. Adding, editing or removing a real ignore file still does
  (#1335).
- **Semantic payloads are re-joined once after upgrade.** The build-time semantic-join
  digest changes, because a module it covers now imports a moved type
  ([#1396](https://github.com/SquashMerge/trellis/pull/1396)). Stored payloads are keyed by
  this digest, so they are re-joined once after upgrade. The owner accepted this on
  2026-11-28. The extractor-input hash is unchanged.

## MCP

- **Incoming callers say what their binding says.** By owner ruling on
  [#994](https://github.com/SquashMerge/trellis/issues/994) (option B),
  `trellis_incoming_calls` still lists every caller it matches by name. Each caller now
  carries a `bindingMatch` tag:
  - `boundHere`: proven bound to the selected declaration;
  - `pointsHere`: its binding names the selected declaration without proof, because it is
    stale, possibly stale, `dispatch` or a pending boundary;
  - `pointsElsewhere`: it names another declaration or an external symbol;
  - `noTarget`: no binding, or no single target.

  `data.bindingMatches` counts the emitted callers per tag. Right after an edit the #724
  exclusion can't apply, and the tags now tell the callers of same-name declarations
  apart. Ranking and the exclusion are unchanged
  ([#1368](https://github.com/SquashMerge/trellis/pull/1368)).
- **A head move during an Architecture wait answers `building`.** An architecture read
  that finds its core building now follows the owner to the head it moved to. It admits
  another read only once that head's core or kept failure is published. Before, a passed
  revision admitted a new read at once, and on a loaded host that could end as
  `deadline_exceeded` ([#1347](https://github.com/SquashMerge/trellis/pull/1347),
  [#1329](https://github.com/SquashMerge/trellis/issues/1329)).
- **`app`-filtered reads answer `building` too:** while the Architecture core builds,
  `trellis_find_symbols`, `trellis_search_symbols` and `trellis_call_graph` with an `app`
  filter answer the `building` failure, with `progress` and `retryAfterMs` 250, instead of
  `deadline_exceeded`. Without `app` nothing changes
  ([#1348](https://github.com/SquashMerge/trellis/pull/1348),
  [#1278](https://github.com/SquashMerge/trellis/issues/1278)).
- **`daemon_stopping`** joins every tool's failure codes. A tool call whose reconnect meets
  a stopping daemon answers it as retryable, and a later call reaches the next daemon
  (#1352, below).
- **`bounded_work` names its bound** in every tool that returns it (#1357, above).

## Rules

By owner ruling on [#1131](https://github.com/SquashMerge/trellis/issues/1131) (options R2
and K1), a rules file can map import specifiers to files and declare cross-app use
([#1385](https://github.com/SquashMerge/trellis/pull/1385)).

- **`[[specifiers]]` maps import specifiers to files.** It is an optional top-level key:
  an array of tables with `prefix` (required), `dir`, `suffix` (only with `dir`) and
  `exact`. An entry needs `dir` or `exact`, and no prefix may start another.
  - JavaScript and TypeScript resolution consults the mappings first, before tsconfig
    `paths`, `baseUrl`, workspaces and package labels.
  - An `exact` name gives its file; otherwise the file is `dir/<name><suffix>`. The path
    is literal, with no extension or `index` candidates.
  - A mapping owns its prefix. A name it can't place is unresolved with
    `javascript_specifier_unmapped`. A mapped path that is no indexed script is unresolved
    with `javascript_specifier_not_indexed`. Neither falls back to a package label.
  - A read that loads no rules, such as a plain `trellis_references`, takes the mappings
    from the checkout's rules file. They never change a semantic producer's tsconfig. A
    checkout without mappings does the same reference work as before.
- **`may_use` judges declared cross-app use.** It is an optional key of an authored
  `[apps.<name>]` table, for example `may_use = { web = ["web-pure", "web-adapters"] }`.
  For a `$layers` pair whose layers share no app, the declaring app's direction is
  judged:
  - it conforms when an app of the source layer declares `may_use` of the destination's
    app and lists the destination layer;
  - it deviates when that app declares `may_use` of the destination's app but lists other
    layers;
  - it stays `unknown`/`cross_app` when nothing is declared, as before.

  Judged pairs still count under `noApp`, and the Architecture view still draws no layer
  edge between apps. A bad `may_use` is a located `invalid_rules`.
- **Trellis's own rules file** maps `trellis-web:`, so the Herdr mod's 16 `trellis-web:`
  imports resolve to `web/` files. By owner ruling, the `web` app's layer is split into
  `web-controllers`, `web-adapters` and `web-pure`. The mod app declares
  `may_use` of `web-pure` and `web-adapters`, and all 14 mod → web pairs conform. The two
  data imports, `tokens` and `controls`, stay unresolved with
  `javascript_specifier_not_indexed`.

## Daemon, CLI and storage

- **`trellis daemon stop` cancels accepted work instead of draining it.** Startup
  reconciliation, the FIFO claim and watcher reconciliation stop at their next
  cancellation check, before publication. Before, the stop waited 23–33 s in small
  experiments and about a minute in the #1293 report. Durable work survives:
  - a queued row stays queued;
  - a claimed row stays `running`, and the next activation completes it;
  - no terminal row moves backwards;
  - a producer run or pickup waiting on its import ends typed and retryable, and its
    request completes on the next activation.

  ([#1351](https://github.com/SquashMerge/trellis/pull/1351)).
- **Clients wait out a stop.** Until it releases its socket, a stopping daemon answers
  every new connection with `daemon_stopping`, before admitting the request.
  - The CLI, `serve` and the `trellis mcp` launch wait up to 60 s, with progress every
    10 s, then reach the next daemon. One deadline covers the whole wait.
  - An ambiguous mutation is never replayed.
  - `trellis api` keeps its 25 s bound.
  - An MCP attach that times out is typed `daemon_unavailable`, not a raw OS error.
  - A bare `trellis daemon` that loses the election says on stderr that another daemon
    is stopping or running

  ([#1352](https://github.com/SquashMerge/trellis/pull/1352),
  [#1293](https://github.com/SquashMerge/trellis/issues/1293)).
- **GC runs hourly and resumes.** A completed pass is stamped, and the next one runs an
  hour later. A pass that yields to queued work or fails resumes at the next hourly tick,
  instead of a day later. Each candidate gets the cheap root and age test before its shape
  and integrity checks. Dead recreation stages and `semantic-stage-*` residue are collected
  with an otherwise-eligible index, and `gc --report` agrees with what GC would collect or
  skip. An active index's own dead recreation stages are removed when it is activated
  ([#1336](https://github.com/SquashMerge/trellis/pull/1336)).
- **`trellis gc --run [--workspace]`** runs one GC pass right away, through that checkout's
  worker. It prints each collected and skipped index with its reason. It ignores the
  schedule; a concurrent pass is `storage_busy` (#1336).
- **Deleted checkouts drop out:** the registry forgets an idle entry whose root no longer
  exists. The browser's checkout list leaves it out, along with a cached index of a deleted
  root. The list is ordered active first, then selectable, then by name
  ([#1337](https://github.com/SquashMerge/trellis/pull/1337),
  [#1316](https://github.com/SquashMerge/trellis/issues/1316)).
- **Recreate after upgrade is `index_not_ready`:** while the daemon recreates an
  earlier-schema index, the CLI, MCP and browser answer the ordinary `index_not_ready` that
  a first index gives. The CLI names the reason, `recreating index after upgrade`. Before,
  they answered `recovery_required: exceptional index recovery deferred`. Corruption keeps
  `recovery_required`. `producer plan` now waits for the first head, as `status` does,
  bounded at 90 s ([#1343](https://github.com/SquashMerge/trellis/pull/1343),
  [#1324](https://github.com/SquashMerge/trellis/issues/1324)).
- **Revisions owed at retirement are released on reactivation.** Startup reconciliation
  makes the release pass due immediately. It runs at the first idle maintenance
  opportunity after reconciliation instead of waiting a full 60-second cadence. Before, a
  stop or quick retirement in that window left the debt in place. The 15-minute grace is
  unchanged
  ([#1366](https://github.com/SquashMerge/trellis/pull/1366),
  [#1291](https://github.com/SquashMerge/trellis/issues/1291)).
- **The private socket directory is removed:** a data root too long for
  `<data>/run/daemon.sock` puts the socket under `/tmp/trellis-<euid>-<hash>/`. A clean
  exit now removes that directory when it is empty
  ([#1340](https://github.com/SquashMerge/trellis/pull/1340),
  [#1338](https://github.com/SquashMerge/trellis/issues/1338)).
- **Diagnostics place a late edit pickup.** Under `TRELLIS_INDEX_DIAGNOSTICS=1`,
  `worker_wake` names what woke the worker: `watch`, `queue`, `request`, `lifecycle`,
  `config`, `test`, `shutdown` or `deadline`. A new `watch_event` marker records every raw
  watcher event. Nothing outside diagnostics changes
  ([#1367](https://github.com/SquashMerge/trellis/pull/1367),
  [#1355](https://github.com/SquashMerge/trellis/issues/1355)). The PR's diagnosis points
  to late macOS FSEvents delivery on one host, not to Trellis. Across 54 timed edit steps
  after `fseventsd` was restarted, the daemon's `watch_event` arrived within 1 ms of an
  independent probe's receipt.

## Semantic search

- **The parity reference corpus is restored.** It was rebuilt by the original method and
  is byte-identical to the pins taken before it was lost, except for `eval.json`, which
  was re-run for the evaluated model only. Its manifest now lives in the repository.
  `check-parity.py --verify-reference` checks that the corpus is present and unchanged.
  The CPU and Metal parity check passes against it on `main` with Candle 0.11.1 and the
  0.2.2 bf16 token table. That is the full-parity evidence 0.2.2 deferred
  ([#1381](https://github.com/SquashMerge/trellis/pull/1381),
  [#1323](https://github.com/SquashMerge/trellis/issues/1323)).

## Development

- **CI is the full verify** (owner ruling 2026-11-26). Contributors run the lint lane and
  focused tests locally, and green pull-request CI is the full verify
  ([#1349](https://github.com/SquashMerge/trellis/pull/1349)).
  - Pushes to `qualify/**` branches run the verify matrix, so a reviewer can qualify an
    exact composition on CI
    ([#1350](https://github.com/SquashMerge/trellis/pull/1350)).
  - Feature Factory's repository verify runs there too, through `tools/ci-verify.sh`
    ([#1353](https://github.com/SquashMerge/trellis/pull/1353)).
- **Rules ratchet:**
  - A source file with no layer now fails the ratchet, as a new `unlayeredFiles` figure,
    and the failure names each file. The one unlayered file, the Architecture core's
    dependency module, is mapped to the query layer. The identities storage shares with it
    move unchanged into a new shared-layer module. By owner approval the record is
    re-baselined: unknown references go from 282 to 317 (425 were measured on `main`
    before the change), and the deviating pairs stay at 2
    ([#1396](https://github.com/SquashMerge/trellis/pull/1396),
    [#1393](https://github.com/SquashMerge/trellis/issues/1393)).
  - The nightly ratchet's new deviating pair is fixed by moving the reference, not by an
    exception (#1392).
- **Trellis's own checkout has no partial files:** a `#[cfg(…)]` attribute on a
  struct-pattern field, which the pinned tree-sitter-rust 0.24.2 can't parse, is rewritten.
  A test in the ordinary lane now fails on any partial file in the checkout. The contract
  records the grammar limit
  ([#1341](https://github.com/SquashMerge/trellis/pull/1341),
  [#1328](https://github.com/SquashMerge/trellis/issues/1328)).
- **Heavy-run lease:**
  - The vendored helper is mimir's two-slot FIFO lease, and `./tools/verify` takes the
    medium tier ([#1325](https://github.com/SquashMerge/trellis/pull/1325)).
  - `heavy_run.py` runs its command directly under an already-held lease, as
    `heavy_run.sh` does ([#1395](https://github.com/SquashMerge/trellis/pull/1395)).
- **Test reliability:** a running retention unit no longer undoes a test's delay of timed
  work ([#1391](https://github.com/SquashMerge/trellis/pull/1391),
  [#1389](https://github.com/SquashMerge/trellis/issues/1389)).
- **Tooling:** `/target-ratchet/` is ignored
  ([#1346](https://github.com/SquashMerge/trellis/pull/1346)).
- **Agent images:** `.mimir/tools.toml` pins scip-typescript 0.4.0 for the agent images
  mimir builds. Nothing reads it until a later mimir release
  ([#1398](https://github.com/SquashMerge/trellis/pull/1398)).
- **Dependencies:**
  - `@agentclientprotocol/claude-agent-acp` 0.110.1 and `@agentclientprotocol/sdk` 2.9.1,
    used by the selection tooling
    ([#1361](https://github.com/SquashMerge/trellis/pull/1361));
  - the `taiki-e/install-action` CI action 2.90.8
    ([#1362](https://github.com/SquashMerge/trellis/pull/1362)).

## Compatibility

Trellis is pre-release; there is no backward compatibility.

- **MCP `toolVersion` 34 → 37.**
  - 35: the `building` failure joins `trellis_find_symbols`, `trellis_search_symbols` and
    `trellis_call_graph` (#1278). The `tools/list` frame is 215,105 bytes modern and 215,048
    legacy.
  - 36: `trellis_incoming_calls` items carry `bindingMatch`, and its data carries
    `bindingMatches`; both are required (#994). The frame grows by 654 bytes.
  - 37: `daemon_stopping` joins every tool's failure-code enum, after `daemon_unavailable`
    (#1293). The frame is 215,993 bytes modern and 215,936 legacy, under the unchanged
    235,520-byte limit.
  - Clients also see changes that don't touch the catalog:
    - `bounded_work` messages name their bound (#1321);
    - a head move during an Architecture wait answers `building` (#1329);
    - a recreate after upgrade answers `index_not_ready` (#1324);
    - semantic imports no longer answer `rebuild_in_progress` for most of their
      publication (#995);
    - `trellis_references` and the rules tools can report the new unresolved reasons
      `javascript_specifier_unmapped` and `javascript_specifier_not_indexed`, and pairs
      judged under `may_use` conform or deviate instead of staying `cross_app`
      (#1131).
- **Native extractor stays `native-v20`; `metricsVersion` stays `metrics:v1`.**
- **Index schema 49 → 50.** Stored freshness rows were computed under the old rule (#1327).
  An older index is recreated, not migrated, so every checkout is re-indexed on first use.
- **Semantic-join digest:** it rotates (#1393), so stored semantic payloads are re-joined
  once after upgrade.
- **Behaviour:**
  - Freshness is per producer language. A manifest, lockfile, project config or
    ignore-file change makes every producer's evidence possibly stale and every producer
    due (#1327).
  - Architecture's stored total counts only the rows Read A decodes, and its limit is
    2 GiB. The source total is gone. A document over 2 MiB is kept as its file module and
    listed as `oversized`, instead of refusing the revision (#1321).
  - The References work allowance is 1.25× larger (#1359).
  - The Architecture owner skips the eager build of a head whose semantic catch-up is
    queued (#1313).
  - The browser's Architecture routes answer 503 `bounded_work` with the bound's message,
    not `Storage is unavailable` (#1321).
  - `trellis daemon stop` cancels accepted work. Clients wait up to 60 s for a stopping
    daemon (#1293).
  - `producer plan` waits up to 90 s for the first head (#1324).
  - GC is hourly. `/api/checkouts` leaves out deleted roots and has a fixed order (#1316).
- **Durable state and configuration:** `requests.db`, producer state and
  `.trellis/producers.toml` are unchanged. `.trellis/rules.toml` gains two optional keys,
  the top-level `[[specifiers]]` and an authored app's `may_use` (#1131); a file without
  them reads as before. GC keeps two cache-wide schedule
  stamps, `gc-last-attempt` and `gc-last-run`. A stop leaves a claimed request `running`
  for the next activation, which already completes interrupted claims.
- **Contract amendments:**
  - [contract-v1](semantic-evidence/contract-v1.md): #1327 freshness rule 2; #1328 the
    tree-sitter-rust grammar limit.
  - Decisions:
    - Decision 0001 (#1327 amendment);
    - Decision 0002 (#1327 rejoin wording);
    - Decision 0008 §1 (#1316, `gc --run`);
    - Decision 0009 (#1293, explicit stop);
    - Decision 0012 (#994 output shape);
    - Decision 0021 (#995, atomicity and GC of unnamed rows).
  - [Local topology](local-topology.md):
    - #1327: D4 and ignore files;
    - #1316: T06 cadence, residue and `gc --run`;
    - #995: T06, unpublished rows;
    - #1324: recreate as `index_not_ready`;
    - #1293: T03, explicit stop and clients during a stop.
  - The [MCP contract](mcp-readonly-pilot-contract.md): #1329, #1278, #1321, #994, #1313
    (the skipped eager build), #1293 and #1131 (the references reasons and judged pairs).
  - [Architecture view](architecture-view.md): #1315, #1329, #1278, #1321, #1313 and
    #1131.
  - [rules.md](rules.md): #1321, the named bounds, the stored total and its 2 GiB limit,
    and `oversized`; #1359, the References allowance; #1131, `[[specifiers]]` and
    `may_use`.
  - [daemon-v1.md](daemon-v1.md): #1316, `/api/checkouts`.
  - [semantic-search-candle.md](semantic-search-candle.md) and
    [releases.md](releases.md): #1323, the restored reference corpus and its per-release
    presence check.

## Upgrade notes

The usual [upgrade recovery](quickstart.md#upgrading-trellis) applies:

- The index schema is now 50, so each checkout is fully re-indexed on first use.
- Trellis retries each producer's last successful `producer run` batch.
- Stored semantic payloads are re-joined once, because the semantic-join digest changed.
- While the old index is recreated, reads answer `index_not_ready` and `producer plan`
  waits.
- If a retry is refused and leaves **needs re-import**, run the producer again.

## Known limitations

See [known limitations](known-limitations.md) before relying on the results. They are
unchanged from [0.2.2](release-notes-0.2.2.md#known-limitations), except:

- **Architecture on large checkouts** now builds up to a stored total of 2 GiB. The
  10,000-file synthetic cohort charges 1.494 GiB; in the measured runs it built within its
  7 GiB budget, at 6.81–6.89 GiB. The
  medium cohort's margin is thin by the daemon's whole-run peak: 1.93 GiB against 2 GiB,
  at n=1. The 7 GiB large budget is a target for measured codebases, not a hard ceiling.
  Decoded rows take about 2.4× their charge, so a revision shaped like that cohort at the
  2 GiB limit may peak near 8 GiB. Past the limit the revision is refused, typed
  `bounded_work` ([#1321](https://github.com/SquashMerge/trellis/issues/1321)).
- **A document over 2 MiB has no Architecture detail.** Indexed under a raised
  `--max-file-bytes`, it contributes only its file module, listed in `partialFiles` as
  `oversized` (#1321).
- **Reads pause briefly while an import publishes.** The import's pre-write transactions,
  capped by row count, and its publication each hold readers out while they commit. No
  time bound is imposed. The longest pauses measured were 1.9 s and 1.5 s in the two
  measured imports. An MCP call that can't outlast one answers the retryable
  `rebuild_in_progress`
  ([#995](https://github.com/SquashMerge/trellis/issues/995)).
- **The memory regressions** of 0.2.2 are reduced, as described [above](#less-memory).
  This release's own [costs](#costs) are listed above.
