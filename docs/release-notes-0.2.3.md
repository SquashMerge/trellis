# Trellis 0.2.3 release notes

**Version:** `0.2.3`. **Release date:** on tag. These notes cover pull requests merged
after the [0.2.2 release](release-notes-0.2.2.md) (tag `v0.2.2`) through
[PR #1358](https://github.com/SquashMerge/trellis/pull/1358). This release trims the memory
that 0.2.2's incremental Architecture snapshot kept, and makes Architecture usable on larger
checkouts. On Trellis's own checkout, a body-only Architecture edit build takes about half
the time it did, and the trims of its kept state lower the live heap after the start-up
build by 28 MiB (#1339) and 206 MiB (#1345). The medium synthetic cohort's first-index peak,
0.2.2's largest memory regression, halves. Architecture now builds on the 1,000-file
synthetic cohort, which 0.2.2 refused, with its build peak under the owner's 2 GiB medium
budget. Semantic evidence now stays `fresh` after
an edit in another language. The MCP `toolVersion` goes from **34 to 36**, the native
extractor stays `native-v20` and `metricsVersion` stays `metrics:v1`. The index schema goes
from **49 to 50**, so every checkout is re-indexed on first use. See
[Compatibility](#compatibility).

## Performance

### How it was measured

Unlike 0.2.2, this release has no release-wide A/B. Every figure below is the A/B its pull
request ran, as its description states it, with that pull request's binaries, run count and
method. The runs used private HOMEs and the shared heavy-run lease, but they were taken
against different `main` commits, so their savings don't add up across rows. Medians are
given as medians; ranges as ranges.

### Results

| Measure | Before | After | Change | PR |
| --- | ---: | ---: | ---: | --- |
| Architecture edit build, Trellis's own checkout, semantic, body-only edit | 3,683 ms | 1,866 ms | −49% | #1315 stack |
| Architecture edit build, Trellis's own checkout, native only | 3,500 ms | 1,766 ms | −50% | #1315 stack |
| Read A in that edit build, semantic / native | 974 / 940 ms | 26 / 52 ms | −97% / −95% | #1315 stack |
| Daemon CPU over the run, semantic / native | 115.5 / 86.1 s | 93.8 / 66.9 s | −19% / −22% | #1315 stack |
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
| Architecture build peak, large synthetic cohort (totals lifted) | 12.25–12.40 GiB | 6.63–6.83 GiB | under 7 GiB | #1360 |

The #1315 stack row compares `main` 5d2abf4e with the stack's head, n=3 per binary per
mode. #1339 and #1345 each compare with `main` aca221ae, after the stack, n=3 per side on
the same `main` runs. #1364 compares one binary with its cap off and on (n=2 on medium, n=1
otherwise). #1358 compares #1357's head with its own (n=2 on medium, n=1 on Trellis). The
#1360 medium and Trellis rows compare `main` d82f7828 with the step-3 prototype (n=2–3), with
Read A's totals skipped on both sides; the large row is the re-measure on `main` 393209b7,
n=3 per side, interleaved. See
[Architecture on larger checkouts](#architecture-on-larger-checkouts) for what the #1360
build included.

Edit to settled Architecture on Trellis's own checkout didn't move with the #1315 stack
(2.99 → 2.89 s semantic, 1.28 → 1.26 s native), and nor did the start-up build.

### Incremental Architecture, Stage 2

The Architecture owner now keeps more of its last build between builds, so a body-only edit
reads and parses only what changed
([#1315](https://github.com/SquashMerge/trellis/issues/1315)). Each kept part gives exactly
what a full build gives; verify mode compared every build in the core, http and semantic
suites with 0 differences.

- **Kept native documents:** the next Read A reads only the documents whose identity
  changed, and gives kept documents the IDs a read at the build's own revision decodes. One
  listing query replaces the per-document fingerprint queries (952 on Trellis's own
  checkout). A Read A that stops leaves the kept documents in place
  ([#1332](https://github.com/SquashMerge/trellis/pull/1332)).
- **The Rust catalog's per-file half is kept:** an incremental build re-indexes and
  re-scans only the changed Rust files and splices them in, then runs the cross-file phases
  as a full build does. If a change moves another file's result (a changed block-scope count
  or outgoing macro state), it declines and parses every Rust file. A clean Rust source is
  replayed without its tree; its private-glob reads are recorded in its charge plan
  ([#1333](https://github.com/SquashMerge/trellis/pull/1333)).
- **Interface extraction is kept per extractor:** Rust routes, Rust `reqwest` calls,
  JavaScript/TypeScript routes and calls, Python and Java each keep their output and Work
  while a digest of what they read is unchanged. Matching calls to routes always runs again.
  A kept part that doesn't fit the build's budget retries the build in full
  ([#1334](https://github.com/SquashMerge/trellis/pull/1334)).
- **An older retained base when the newest needs a full build:** the owner retains two
  cores. When the newest needs a full build (`DirtyMajority`, a changed document set, a
  catalog gate), the build compares against the older one and builds on it if it can. This
  covers slow semantic catch-up, where a native-only build published in full made the
  catch-up build run in full too. An ordinary edit still compares against one base
  ([#1342](https://github.com/SquashMerge/trellis/pull/1342)).
- **Contract text caught up** with 0.2.2's incremental gates: every reference language's
  catalog digest, and catch-up builds that stay incremental
  ([#1331](https://github.com/SquashMerge/trellis/pull/1331)).

### Less memory

The kept state above cost memory, as 0.2.2's kept snapshot had. The owner accepted that
trade-off on 2026-11-25, with trims to follow under
[#1313](https://github.com/SquashMerge/trellis/issues/1313). These are the trims merged:

- **Charge plans are held compactly:** a retained core's per-source charge plans use
  52-byte records, one text arena per source and a shared label table, instead of a full
  record with its own strings per request. On Trellis's own checkout the plans fell from
  33.6 MB to 17.5 MB over the same 139,290 requests. Endpoint and eligibility arrays are
  shared between the dependency index and the cores
  ([#1339](https://github.com/SquashMerge/trellis/pull/1339)).
- **Kept native rows hold no per-row copies** of their document's key, native revision or
  proof ID; a later Read A refills them. The decoded row vectors are sized exactly. This
  costs about 20 ms per edit build's Read A
  ([#1345](https://github.com/SquashMerge/trellis/pull/1345)).
- **Each prepared publication batch is capped at 8 MiB of raw spool bytes,** besides its
  document count, so the two batches alive at once no longer grow with document size. A
  document over the cap forms its own batch. Batch boundaries change only when the next
  decode starts, not the rows written or the first error
  ([#1364](https://github.com/SquashMerge/trellis/pull/1364)). This addresses the medium
  cohort's first-index regression listed in
  [0.2.2](release-notes-0.2.2.md#memory-regressions) (+492 MB, to 1,213 MB, against 0.2.1):
  #1364 measured that peak at 1,215 MiB without the cap and 596 MiB with it.

### Architecture on larger checkouts

0.2.2 refused Architecture on the 1,000- and 10,000-file synthetic cohorts with an
unnamed `bounded_work` ([#1321](https://github.com/SquashMerge/trellis/issues/1321)).
By owner rulings of 2026-11-26, Architecture's build-peak targets are **2 GiB on the medium
cohort and 7 GiB on the large one**.

- **Each bound is named, with the observed value:** a document's source over 2 MiB (the
  first such path in key order), the source total over 256 MiB, the stored total over
  512 MiB, or a retained manifest or config input over 16 MiB. The totals report the whole
  revision's value. The CLI prints it, MCP says
  `Architecture projection work bound exceeded: <bound>` for every `bounded_work`, and the
  browser's Architecture routes answer 503 `bounded_work` with that message instead of
  `Storage is unavailable` ([#1357](https://github.com/SquashMerge/trellis/pull/1357)).
- **The stored total counts only what Read A decodes:** each document's source and its
  declaration, signature, header, parameter, call and region rows, plus the retained inputs.
  References, coverage roles, capability and macro rows and class rows no longer count. The
  512 MiB value is unchanged. The medium cohort now charges 346.5 MiB and builds; Trellis's
  own checkout charges 202.1 MiB, 2.5× under the bound
  ([#1358](https://github.com/SquashMerge/trellis/pull/1358)).
- **Large reads parse in language lanes:** a read whose parsed documents total over 8 MiB
  of source parses, prepares and builds catalogs one group of languages at a time and drops
  each group's trees before the next, instead of holding every tree at once. A smaller read
  is the single pass as before. Resolution, Work and answers are unchanged: the PR compared
  rules, references and endpoints answers byte for byte on every run, after renaming the
  binary-specific revision and proof IDs, and verify mode
  compared every build of two edit series
  ([#1360](https://github.com/SquashMerge/trellis/pull/1360)).

The #1360 figures in [Results](#results) were measured on the step-3 prototype, which also
included [#1359](https://github.com/SquashMerge/trellis/pull/1359)'s chunked Read A decode,
not yet in this release. The PR attributes the peaks to its own lanes, since every cohort
peaked while parsing, above Read A. On the large cohort the lanes cost about 1.5–2 s,
because the four catalogs no longer build at once: build time rose by a median 10% on the
re-measure (26.8–28.3 s to 28.8–31.5 s), and 4–5% on medium and Trellis's own checkout.

### Costs

Not every figure fell:

- **The #1315 stack's kept state:** against `main` 5d2abf4e, footprint after the edit
  series rose by 110 MiB (semantic) and 219 MiB (native), the edit-series footprint peak by
  374 and 174 MiB, and idle after start-up or restart by 7–36 MiB. #1339 and #1345, above,
  were measured after it.
- **First index with the 8 MiB batch cap:** 2% slower on the medium cohort (12.13 →
  12.38 s), 6% on Trellis's own checkout (9.03 → 9.58 s, n=1) and 1.6% on the large cohort
  (62.19 → 63.19 s, n=1) (#1364).
- **Architecture builds in lanes:** +4–10%, above.
- **Read A after #1345:** about +20 ms per edit build.

## Semantic evidence

- **An edit in another language keeps evidence fresh:** freshness now compares a manifest
  of the documents in the producer's own languages, not the whole checkout's. A
  `tools/*.py` change no longer leaves rust-analyzer's or scip-typescript's evidence
  `possiblyStale`, `describe` `available: false` and every call stopped at the root as
  `staleTarget`. An edit in the producer's own languages still leaves its evidence
  `possiblyStale`. Retained historical evidence is unchanged
  ([#1335](https://github.com/SquashMerge/trellis/pull/1335),
  [#1327](https://github.com/SquashMerge/trellis/issues/1327)).
- **A manifest change makes producers due:** with automatic re-runs on, a change to a
  manifest, lockfile, project config or ignore file makes every producer with an imported
  run due, because those inputs are compared checkout-wide. A change confined to other
  languages' documents still doesn't (#1335).
- **Absent ignore files don't count:** only present `.gitignore`/`.ignore` files enter the
  revision's config hash, so a file in a new directory without one changes no producer's
  freshness or due state. Adding, editing or removing a real ignore file still does
  (#1335).

## MCP

- **Incoming callers say what their binding says:** by owner ruling on
  [#994](https://github.com/SquashMerge/trellis/issues/994) (option B),
  `trellis_incoming_calls` still lists every caller it matches by name, and each caller now
  carries `bindingMatch`: `boundHere` (proven bound to the selected declaration),
  `pointsHere` (its binding names it without proof: stale, possibly stale, `dispatch` or a
  pending boundary), `pointsElsewhere` (it names another declaration or an external symbol)
  or `noTarget` (no binding, or no single target). `data.bindingMatches` counts the emitted
  callers per tag. Right after an edit, when the #724 exclusion can't apply, the callers of
  same-name declarations can now be told apart. Ranking and the exclusion are unchanged
  ([#1368](https://github.com/SquashMerge/trellis/pull/1368)).
- **A head move during an Architecture wait answers `building`:** an architecture read
  that finds its core building now follows the owner to the head it moved to, and admits
  another read only once that head's core or kept failure is published. Before, a passed
  revision admitted a new read at once, which on a loaded host could end as
  `deadline_exceeded` ([#1347](https://github.com/SquashMerge/trellis/pull/1347),
  [#1329](https://github.com/SquashMerge/trellis/issues/1329)).
- **`app`-filtered reads answer `building` too:** `trellis_find_symbols`,
  `trellis_search_symbols` and `trellis_call_graph` with an `app` filter answer the
  `building` failure, with `progress` and `retryAfterMs` 250, while the Architecture core
  builds, instead of `deadline_exceeded`. Without `app` nothing changes
  ([#1348](https://github.com/SquashMerge/trellis/pull/1348),
  [#1278](https://github.com/SquashMerge/trellis/issues/1278)).
- **`bounded_work` names its bound** in every tool that returns it (#1357, above).

## Daemon, CLI and storage

- **GC runs hourly and resumes:** a completed pass is stamped, and the next runs an hour
  later; a pass that yields to queued work or fails resumes at the next hourly tick instead
  of a day later. Each candidate gets the cheap root and age test before its shape and
  integrity checks. Dead recreation stages and `semantic-stage-*` residue are collected with
  an otherwise-eligible index, and `gc --report` agrees with what GC would collect or skip.
  An active index's own dead recreation stages are removed when it is activated
  ([#1336](https://github.com/SquashMerge/trellis/pull/1336)).
- **`trellis gc --run [--workspace]`** runs one GC pass now, through that checkout's
  worker, and prints each collected and skipped index with its reason. It ignores the
  schedule; a concurrent pass is `storage_busy` (#1336).
- **Deleted checkouts drop out:** the registry forgets an idle entry whose root no longer
  exists, and the browser's checkout list leaves it out, along with a cached index of a
  deleted root. The list is ordered active first, then selectable, then by name
  ([#1337](https://github.com/SquashMerge/trellis/pull/1337),
  [#1316](https://github.com/SquashMerge/trellis/issues/1316)).
- **Recreate after upgrade is `index_not_ready`:** while the daemon recreates an
  earlier-schema index, the CLI, MCP and browser answer the ordinary `index_not_ready` a
  first index gives (the CLI names `recreating index after upgrade`), not
  `recovery_required: exceptional index recovery deferred`. Corruption keeps
  `recovery_required`. `producer plan` now waits for the first head, as `status` does,
  bounded at 90 s ([#1343](https://github.com/SquashMerge/trellis/pull/1343),
  [#1324](https://github.com/SquashMerge/trellis/issues/1324)).
- **Revisions owed at retirement are released on reactivation:** when startup
  reconciliation succeeds, the worker runs a release pass before it reports `Ready`,
  instead of waiting one 60-second maintenance interval, during which a stop or a quick
  retirement left the debt in place. The 15-minute grace is unchanged
  ([#1366](https://github.com/SquashMerge/trellis/pull/1366),
  [#1291](https://github.com/SquashMerge/trellis/issues/1291)).
- **The private socket directory is removed:** a data root too long for
  `<data>/run/daemon.sock` puts the socket under `/tmp/trellis-<euid>-<hash>/`. A clean
  exit now removes that directory when it is empty
  ([#1340](https://github.com/SquashMerge/trellis/pull/1340),
  [#1338](https://github.com/SquashMerge/trellis/issues/1338)).
- **Diagnostics place a late edit pickup:** under `TRELLIS_INDEX_DIAGNOSTICS=1`,
  `worker_wake` names what woke the worker (`watch`, `queue`, `request`, `lifecycle`,
  `config`, `test`, `shutdown`, or `deadline`), and a new `watch_event` marker records every
  raw watcher event. The PR's diagnosis points to late macOS FSEvents delivery on one host,
  not to Trellis: across 54 timed edit steps after `fseventsd` was restarted, the daemon's
  `watch_event` arrived within 1 ms of an independent probe's receipt. Nothing outside
  diagnostics changes ([#1367](https://github.com/SquashMerge/trellis/pull/1367),
  [#1355](https://github.com/SquashMerge/trellis/issues/1355)).

## Development

- **CI is the full verify** (owner ruling 2026-11-26): contributors run the lint lane and
  focused tests locally, and green pull-request CI is the full verify
  ([#1349](https://github.com/SquashMerge/trellis/pull/1349)). Pushes to `qualify/**`
  branches run the verify matrix, so a reviewer can qualify an exact composition on CI
  ([#1350](https://github.com/SquashMerge/trellis/pull/1350)), and Feature Factory's
  repository verify runs there through `tools/ci-verify.sh`
  ([#1353](https://github.com/SquashMerge/trellis/pull/1353)).
- **Heavy-run lease:** the vendored helper is mimir's two-slot FIFO lease, and
  `./tools/verify` takes the medium tier
  ([#1325](https://github.com/SquashMerge/trellis/pull/1325)).
- **Trellis's own checkout has no partial files:** a `#[cfg(…)]` attribute on a
  struct-pattern field, which the pinned tree-sitter-rust 0.24.2 can't parse, is rewritten,
  and a test in the ordinary lane now fails on any partial file in the checkout. The
  contract records the grammar limit
  ([#1341](https://github.com/SquashMerge/trellis/pull/1341),
  [#1328](https://github.com/SquashMerge/trellis/issues/1328)).
- **Tooling:** `/target-ratchet/` is ignored
  ([#1346](https://github.com/SquashMerge/trellis/pull/1346)).

## Compatibility

Trellis is pre-release; there is no backward compatibility.

- **MCP `toolVersion` 34 → 36.**
  - 35: the `building` failure joins `trellis_find_symbols`, `trellis_search_symbols` and
    `trellis_call_graph` (#1278). The `tools/list` frame is 215,105 bytes modern and 215,048
    legacy, under the unchanged 235,520-byte limit.
  - 36: `trellis_incoming_calls` items carry `bindingMatch` and its data carries
    `bindingMatches`, both required (#994). The frame grows by 654 bytes.
  - Without a catalog change, clients also see: `bounded_work` messages that name their
    bound (#1321), `building` after a head move during an Architecture wait (#1329), and
    `index_not_ready` during a recreate after upgrade (#1324).
- **Native extractor stays `native-v20`; `metricsVersion` stays `metrics:v1`.**
- **Index schema 49 → 50.** Stored freshness rows were computed under the old rule (#1327).
  An older index is recreated, not migrated, so every checkout is re-indexed on first use.
- **Behaviour:**
  - Freshness is per producer language; a manifest, lockfile, project config or ignore-file
    change makes every producer's evidence possibly stale and every producer due (#1327).
  - The browser's Architecture routes answer 503 `bounded_work` with the bound's message,
    not `Storage is unavailable` (#1321).
  - Architecture's stored total counts only the rows Read A decodes, so revisions refused
    in 0.2.2 can now build (#1321).
  - `producer plan` waits up to 90 s for the first head (#1324).
  - GC is hourly; `/api/checkouts` leaves out deleted roots and has a fixed order (#1316).
- **Durable state and configuration** are unchanged: `requests.db`, producer state,
  `.trellis/rules.toml` and `.trellis/producers.toml`. GC keeps two cache-wide schedule
  stamps, `gc-last-attempt` and `gc-last-run`.
- **Contract amendments:** [contract-v1](semantic-evidence/contract-v1.md) (#1327
  freshness rule 2; #1328 tree-sitter-rust grammar limit); Decision 0001 (#1327 amendment),
  Decision 0002 (#1327 rejoin wording), Decision 0008 §1 (#1316, `gc --run`) and Decision
  0012 (#994 output shape); [local topology](local-topology.md) (#1327 D4 and ignore files;
  #1316 T06 cadence, residue and `gc --run`; #1324 recreate as `index_not_ready`); the
  [MCP contract](mcp-readonly-pilot-contract.md) (#1329, #1278, #1321, #994);
  [architecture view](architecture-view.md) (#1315, #1329, #1278, #1321);
  [rules.md](rules.md) (#1321, the named bounds and the stored total); and
  [daemon-v1.md](daemon-v1.md) (#1316, `/api/checkouts`).

## Upgrade notes

The usual [upgrade recovery](quickstart.md#upgrading-trellis) applies. The index schema is
now 50, so each checkout is fully re-indexed on first use, and Trellis retries each
producer's last successful `producer run` batch. While the old index is recreated, reads
answer `index_not_ready` and `producer plan` waits. If a retry is refused and leaves
**needs re-import**, run the producer again.

## Known limitations

See [known limitations](known-limitations.md) before relying on the results. They are
unchanged from [0.2.2](release-notes-0.2.2.md#known-limitations), except:

- **Architecture on large checkouts:** the stored total now counts only the rows Read A
  decodes, and the error names the bound it hit. The 1,000-file synthetic cohort (346.5 MiB)
  and Trellis's own checkout (202.1 MiB) are under the unchanged 512 MiB limit. The
  10,000-file cohort is still over it, at an estimated 1.5 GiB, so its Architecture fails
  with `bounded_work: architecture stored total: … over the 512 MiB limit`
  ([#1321](https://github.com/SquashMerge/trellis/issues/1321)).
- **The memory regressions** of 0.2.2 are reduced as [above](#less-memory); the
  [costs](#costs) of this release are listed above.
