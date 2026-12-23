# Amendment (#989): ranked callable metrics

- **Issue:** [#989](https://github.com/SquashMerge/trellis/issues/989)
- **Owner ruling:** [2026-11-29 product scope](https://github.com/SquashMerge/trellis/issues/989): rank existing measured callables across revision, app and directory, with inclusive thresholds, counts and pagination, through CLI and MCP; no new scoring or CI enforcement.
- **Date:** 2026-11-29
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-11-29 scope ruling on #989 (confirmed 2026-12-02: all four metrics) and the supervisor's review rulings (pinned continuation, rules-input restart semantics).
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport), [Shared schema and limits](../../mcp-readonly-pilot-contract.md#shared-schema-and-limits), [Apps and app filters](../../mcp-readonly-pilot-contract.md#amendment-851-apps-in-describe-an-app-filter-and-trellis_endpoints), [Result completeness, bounds and failure precedence](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence), [Aggregation and unavailability](../../metrics.md#aggregation-and-unavailability), [Rows shared with Architecture](../../metrics.md#rows-shared-with-architecture-556), [#1590 catalog budget](1590-small-output-schemas.md#amendment-1590-small-advertised-output-schemas)

This ratified amendment records the additive wire contract.
The owner ruling settles product scope; it does not approve a change to the existing
response or catalog caps, scoring, topology, or CI failure policy.

## Query and population

*Proposed amendment [#1744: Explore's document-scoped measured callable population](1744-explore-metrics.md#input-and-population); classic selectors and ranking are unchanged.*

Append `trellis_metrics` after `trellis_rules_for`, making
sixteen tools and `toolVersion:53`. It is read-only,
nondestructive, idempotent and closed-world. Its entry follows the #1455 exact
cleanups, and its description says that, with `app`, `building` (retryable) means
the architecture is still being computed: call again after `error.retryAfterMs`.
It is app-capable, **not** an Architecture-group tool.

Input is closed: required `schemaVersion:1` and
`metric:"cognitive"|"cyclomatic"|"loc"|"parameters"`; optional `workspace`,
`expectedBasis`, `scope`, `app`, `sourceSetId`, `path`, `role`, `min`, `limit`,
`offset`. Supplied optional values are never null. Existing workspace and basis
validation and unknown/missing/common/tool/workspace error ordering apply.

Scope defaults to `revision`, which forbids `sourceSetId` and `path`. `app` is
revision-only and uses the effective assignment at the selected code pin, with
live rules captured once per read. A name shared by detected manifests selects
their union; an exact manifest selects that app. Unknown apps are `not_found`;
known apps with no measured callables succeed empty. Missing rules allow detected
apps; invalid app rules fail with sanitized `invalid_rules`. Non-app reads do not
require rules. Retained-pin app reads do not use head-only membership helpers.

`directory` requires `sourceSetId` and `path`, forbids `app`, and recursively
selects path segments, not string prefixes. Empty path selects the source-set
root. Existence is established from the selected manifest independently of
callable matches. An absent directory is `not_found`.

Role defaults to `all`, with `production` and `test` filtering declarations.
Eligible rows are existing measured functions, methods, constructors and
anonymous functions, including partial/recovered measured rows. Non-callables
and unmeasured closures are excluded. There are no workbench hidden/vendor/
fixture exclusions. All four metrics reuse existing nonnullable scores, including
zero parameters. `loc` is physical callable LOC, not SLOC.

`min` is optional, inclusive (`value >= min`); omission includes all eligible
rows. `eligibleCount` is before the threshold, `crossingCount` after it, both
before pagination. Sort descending by value, then ascending by sourceSetId,
language, path, range.start, range.end, sid. Limit defaults to 20, range 1–50;
offset defaults to zero. All numeric arguments use exact safe UInt
0–9007199254740991, accepting integral decimal/exponent spellings without a
float round trip. Offset equal to crossingCount succeeds empty; greater is
`range_too_large`. No additional population or offset ceiling is introduced.

## Result and lifecycle

The ordinary attributed MCP envelope remains: schemaVersion, requestId,
workspace, catchingUp, evidenceBasis, data, warnings, partial, truncated,
truncationReason. Success has structural `partial:true`, a `syntaxOnly` warning,
`truncated:false`, `truncationReason:null`. Continuation is pagination, not
clipping. Tool results have structuredContent, isError, one bounded text summary
counting `data.declarations`, and modern `resultType:"complete"`. No `ok` or CLI
wrapper is added.

Data is closed, with every field present:

```
metricsVersion:"metrics:v1", indexGeneration, indexRevision,
scope, app, sourceSetId, path, role, metric, min,
eligibleCount, crossingCount,
declarations:[{sourceSetId,language,path,sid,range,name,kind,role,value}],
page:{offset,nextOffset,total}, partialFiles
```

Unused selectors and min are null; anonymous names are null. Row kind is
function, method, constructor or anonymousFunction. Native ranges, languages,
identifiers, roles and partial-file entries retain their existing meaning.
Data's pin equals evidenceBasis. Page total equals crossingCount; nextOffset
counts every actually emitted row. Whole-scope partialFiles remain outside the
page, unaffected by role, threshold or offset.

Continue with the same arguments, `expectedBasis: evidenceBasis` from the first
page, and `offset: nextOffset`. A nonzero `offset` without `expectedBasis` (MCP)
or `--pin` (CLI) is rejected with a typed `invalid_request` (surfaced as
`invalid_argument` by CLI argument validation). Keep that basis for every
continuation; never combine pages from different bases. The server resolves that retained pin or
returns the existing typed `revision_conflict` / `store_unavailable` failure.
The basis pins code, not live rules. For app scope, any rules edit invalidates
accumulated pages: discard them and restart at offset zero using the new rules.
The server does not detect rules changes between calls or reject them; callers
must not continue an app scan across a rules edit.

*Proposed amendment [#1744: Explore metrics detail, paging and app/layer rules-edit restart](1744-explore-metrics.md#paging-admission-and-failures).*

One native admitted read uses the shared ranked runtime query, with the existing
workspace selection, admission, capacity, cancellation, five-second deadline,
root/generation fences and atomic finish. It never invokes the CLI, a socket
client or per-file tools. App acquisition may ask the Architecture owner and wait
outside the admitted read; `building` remains attributed, retryable, with basis,
progress and retryAfterMs. Rules remain live across pages and retries.

Failures are the sixteen common codes plus invalid_rules, bounded_work,
response_too_large, workspace_selection_failed and building. No rules_not_found,
diagnostic or cancelled error is added. Required currentBasis/currentContentHash
and workspace/selection attribution coupling remain. Only building carries
progress/retryAfterMs, requires nonnull basis, retryable true and null hash.
Invalid fields/types/selectors/unsafe or nonintegral numbers are invalid_request;
a safe limit outside 1–50 is range_too_large. Invalid pins retain
revision_conflict; released pins retain store_unavailable. Corruption schedules
recovery and fails atomically. Cancellation suppresses the response.

## Frame fitting and preservation

A dedicated prefix fit targets approximately 24,576 bytes, charging the complete
attributed envelope, summary, modern fields and JSON-RPC framing plus reserve.
It emits at most the requested rows, never skips a large row, and recomputes
nextOffset from the emitted prefix. A lone target-oversized row is allowed only
when its complete LF-terminated frame fits 65,536 bytes. An oversized first row
fails atomically, not as an empty nonadvancing page. Fixed selectors, counts and
full partialFiles are never clipped: fixed metadata overflow fails even with no
crossing rows or an empty terminal page. Fixed metadata over the target but
under the hard cap may succeed empty or with a fitting single row.

Request 16,384, response 65,536 and catalog transport 262,144-byte caps
are unchanged.

**Catalog budget addendum (Ratification: ratified by the supervisor on 2026-12-10; it records the owner's 2026-12-09 ruling on #1478 verbatim; text cleared by Prime2 at 31cb5586).** In the [Budget bullet of #1590](1590-small-output-schemas.md), the #1376 253,952-byte budget no longer applies to the opt-in full catalog (`--tools all --full-output-schemas`), per the owner (2026-12-09, #1478); the unchanged 262,144-byte `CATALOG_BYTES` bounds it in modern and legacy mode. The default catalog and per-entry budgets are unchanged.

*Amended by [#1725: a 512 KiB catalog cap with a named full-catalog headroom](1725-catalog-cap.md): `CATALOG_BYTES` is 524,288 bytes, and the full catalog keeps a 16,384-byte headroom under it.*

CLI uses `trellis metrics --rank-by cognitive|cyclomatic|loc|parameters`, with
optional --min/--limit/--offset/--app and existing --pin/--role/--json. Ranked-only
flags require rank-by. Ranked mode rejects file/declaration scopes, explicit
aggregate/metrics/language/sid and conflicting selectors. The daemon's existing
metrics operation discriminates by presence of rankBy and independently validates
before activation. It retains framing, admission, deadlines and atomic 64 MiB
finish. JSON retains the catchingUp/payload wrapper. Text echoes selectors, pin,
metric/min, both counts, escaped tab-separated row cells and page/full partial
metadata. Threshold crossing does not change the success exit code.

Ordinary metrics, aggregation, browser topCognitive, score computation, storage
and Architecture summary meanings are unchanged. Prepared metrics carry their
pin explicitly: a mismatch falls back to fresh traversal; a matching incomplete
map is a typed atomic failure, never mixed with fresh rows.
